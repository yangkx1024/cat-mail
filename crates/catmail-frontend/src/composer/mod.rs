//! Window-independent composer model.
//!
//! This module manages initial draft setup, available sender identities, saved draft fields,
//! and the save, send, and close lifecycle.
//!
//! Every new message, reply, or forward starts as a draft in the engine. The composer
//! automatically saves changes shortly after typing stops, so closing the window or app
//! loses no work. Closing an untouched new draft deletes it.
//!
//! Engine calls for a single draft never overlap ([`Lifecycle`]). Any in-flight save finishes
//! before the next save starts, and sending or closing waits for active saves to complete so
//! older content cannot overwrite sent content.

pub mod recipients;
pub mod rich_text;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use catmail_core::{
    AccountId, Address, Draft, DraftBody, DraftChanges, DraftContent, DraftEditor, DraftId,
    EditMark, Forwarding, Identity, IdentityId, MailClient, MessageId, Quote, QuoteHead,
    format_addresses, parse_addresses,
};
use futures_channel::oneshot;

use crate::confirm::Confirm;
use crate::format;
use crate::i18n::Text;
use crate::mailbox::list::Row;
use crate::mailbox::{AccountEntry, Place};
use rich_text::Images;

/// How long typing has to pause before the draft is saved.
pub const SAVE_DELAY: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposeFrom {
    New(AccountId),
    Reply {
        message: MessageId,
        all: bool,
    },
    /// Forwards a message, either inline or as a full attachment ([`Forwarding::as_attachment`]).
    Forward {
        message: MessageId,
        as_attachment: bool,
    },
    /// A local draft to edit.
    Draft(DraftId),
    /// A draft another client left in an account's Drafts folder, to edit as a local draft.
    ServerDraft(MessageId),
}

#[derive(Debug, Clone)]
pub struct Opening {
    /// Lists the sender identities available for the From field.
    pub identities: Vec<Identity>,
    pub draft: Draft,
    /// Editor handle that updates the draft. The window owner must hold the accompanying
    /// [`EditMark`] from [`ComposeFrom::start`] for the window's lifetime to block concurrent edits.
    pub editor: DraftEditor,
    /// Indicates whether this composer created the draft (see [`Lifecycle::new`]).
    pub created_here: bool,
    /// Places initial focus in the message body instead of the To field.
    pub focus_body: bool,
    /// Maps inline image Content-IDs to their local file paths.
    pub images: Images,
    /// What the To, Cc and Bcc fields hold as the window opens: the draft's addresses,
    /// then what another client left unfinished
    /// ([`MailClient::unfinished_recipients`]), for the user to go on typing. The draft
    /// doesn't hold the latter, and a field with one doesn't parse.
    pub recipients: [String; 3],
}

/// The text of a recipient field: `addresses`, then what isn't one yet.
fn recipients_text(addresses: &[Address], unfinished: &[String]) -> String {
    let mut entries = Vec::new();
    if !addresses.is_empty() {
        entries.push(format_addresses(addresses));
    }
    entries.extend(unfinished.iter().cloned());
    entries.join(", ")
}

impl ComposeFrom {
    /// Returns what editing `row` opens, if the row is a draft: one written here, or one
    /// another client left in the Drafts folder.
    pub fn editing(row: &Row) -> Option<Self> {
        match row {
            Row::Draft(draft) => Some(Self::Draft(draft.id)),
            Row::ServerDraft(draft) => Some(Self::ServerDraft(draft.message.id)),
            Row::Message(_) | Row::Outbox(_) => None,
        }
    }

    /// Creates or loads the draft, opens it for editing, and fetches valid sender identities.
    pub async fn start(self, client: &MailClient) -> catmail_core::Result<(Opening, EditMark)> {
        let mut created_here = !matches!(self, ComposeFrom::Draft(_));
        let id = match self {
            ComposeFrom::New(account) => {
                client
                    .create_draft(account, None, DraftContent::default(), Vec::new())
                    .await?
                    .id
            }
            ComposeFrom::Reply { message, all } => {
                client
                    .reply(message, all, None, String::new(), Vec::new())
                    .await?
                    .id
            }
            ComposeFrom::Forward {
                message,
                as_attachment,
            } => {
                let forwarding = Forwarding {
                    as_attachment,
                    ..Default::default()
                };
                client
                    .forward(message, None, forwarding, Vec::new())
                    .await?
                    .id
            }
            ComposeFrom::Draft(id) => id,
            ComposeFrom::ServerDraft(message) => {
                let imported = client.import_server_draft(message).await?;
                // Closed untouched, a draft made just now is deleted, which leaves the
                // message as it was; one made of it before is the user's.
                created_here = imported.created;
                imported.draft.id
            }
        };
        // Re-read the draft as it opens; this snapshot holds until the window closes.
        let (editor, mark, draft) = client.edit_draft(id).await?;
        let identities = client.draft_senders(draft.id).await?;
        // Of a draft taken from another client's and not changed since, however it is
        // opened: the mark keeps it from changing meanwhile.
        let unfinished = client.unfinished_recipients(draft.id).await?;
        let mut images = Images::default();
        for (id, path) in editor.images().await? {
            images.insert(id, path);
        }
        // Focus the body when recipients are already filled in.
        let focus_body = match self {
            ComposeFrom::Reply { .. } => true,
            ComposeFrom::Draft(_) | ComposeFrom::ServerDraft(_) => {
                !draft.content.to.is_empty() && unfinished.is_empty()
            }
            _ => false,
        };
        let content = &draft.content;
        let recipients = [
            recipients_text(&content.to, &unfinished.to),
            recipients_text(&content.cc, &unfinished.cc),
            recipients_text(&content.bcc, &unfinished.bcc),
        ];
        let opening = Opening {
            identities,
            draft,
            editor,
            created_here,
            focus_body,
            images,
            recipients,
        };
        Ok((opening, mark))
    }
}

/// Selects the sender account for a new message from the active view, or falls back to the first account.
pub fn new_message_account(place: Option<Place>, accounts: &[AccountEntry]) -> Option<AccountId> {
    place
        .and_then(|place| place.account_in(accounts))
        .or_else(|| accounts.first())
        .map(|entry| entry.account.id)
}

pub fn window_title(subject: &str) -> Text {
    match subject.trim() {
        "" => Text::key("composer.new_message"),
        subject => subject.into(),
    }
}

/// Represents an available sender identity for the From selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub identity: IdentityId,
    pub title: String,
}

/// Builds sender options in engine order (grouped by account, default first). Duplicate email
/// addresses include their SMTP host so the user can tell them apart.
pub fn senders(identities: &[Identity]) -> Vec<Sender> {
    identities
        .iter()
        .map(|identity| {
            let address = identity.address();
            let twice = identities
                .iter()
                .filter(|other| other.email.eq_ignore_ascii_case(&identity.email))
                .count()
                > 1;
            let title = if twice {
                format!("{address} · {}", identity.smtp.host)
            } else {
                address.to_string()
            };
            Sender {
                identity: identity.id,
                title,
            }
        })
        .collect()
}

pub fn error_text(e: &catmail_core::Error) -> String {
    let text = e.to_string();
    let mut chars = text.chars();
    let mut sentence: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !sentence.ends_with('.') {
        sentence.push('.');
    }
    sentence
}

/// Draft fields submitted to the engine on save, including sender identity and quote retention.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    pub from: IdentityId,
    /// Draft fields excluding the quote, which the composer only keeps or removes.
    pub content: DraftContent,
    /// Retains the original quote; once removed, the composer cannot restore it.
    pub quoted: bool,
}

impl Written {
    /// Extracts a [`Written`] snapshot from a stored [`Draft`] without copying the potentially large quote body.
    pub fn of(draft: &Draft) -> Self {
        let content = &draft.content;
        Written {
            from: draft.identity,
            content: DraftContent {
                subject: content.subject.clone(),
                to: content.to.clone(),
                cc: content.cc.clone(),
                bcc: content.bcc.clone(),
                body: content.body.clone(),
                quote: None,
            },
            quoted: content.quote.is_some(),
        }
    }

    /// Converts this snapshot into [`DraftChanges`]. Answering inline moves the quote into the
    /// body and clears the separate quote field in the same update, so the quote is never lost
    /// or duplicated.
    pub fn changes(self) -> DraftChanges {
        let mut changes = DraftChanges::all(self.from, self.content);
        if !self.quoted {
            changes.quote = Some(None);
        }
        changes
    }
}

/// Returns the heading text for a quote banner, showing either the reply attribution or a forward label.
pub fn quote_heading(quote: &Quote) -> Text {
    match &quote.head {
        QuoteHead::Reply(attribution) => attribution.to_string().into(),
        QuoteHead::Forward(_) => Text::key("composer.forwarded_message"),
        QuoteHead::Verbatim => Text::key("composer.quoted_text"),
    }
}

/// Identifies an address input field that can display a validation error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    To,
    Cc,
    Bcc,
}

/// Pairs an address field with its validation error message.
pub type FieldError = (Field, Text);

/// Borrowed draft field values read directly from the composer UI.
#[derive(Debug, Clone)]
pub struct Fields<'a> {
    pub to: &'a str,
    pub cc: &'a str,
    pub bcc: &'a str,
    pub subject: &'a str,
    pub body: DraftBody,
    /// Indicates that the user has not removed the quote.
    pub quoted: bool,
}

pub fn discard_confirm() -> Confirm {
    Confirm {
        title: Text::key("composer.discard_title"),
        description: Text::key("composer.discard_desc"),
        action: Text::key("common.discard"),
    }
}

pub fn draft_deletion(subject: Option<&str>) -> Confirm {
    Confirm {
        title: Text::key("draft.delete_title").arg("subject", format::subject(subject)),
        description: Text::key("draft.delete_desc"),
        action: Text::key("common.delete"),
    }
}

/// Validates whether the draft can be sent and returns the first blocking field error.
pub fn unsendable(written: &Written, problem: Option<FieldError>) -> Option<FieldError> {
    problem.or_else(|| {
        written
            .content
            .recipients()
            .next()
            .is_none()
            .then(|| (Field::To, Text::key("composer.add_recipient")))
    })
}

/// Save indicator state shown in the composer footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveStatus {
    Saving,
    Saved,
    Failed(String),
}

impl SaveStatus {
    pub fn text(&self) -> Text {
        match self {
            SaveStatus::Saving => Text::key("composer.status.saving"),
            SaveStatus::Saved => Text::key("composer.status.saved"),
            SaveStatus::Failed(error) => Text::key("composer.status.not_saved").arg("error", error),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Send,
    Close,
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SaveState {
    Unchanged,
    Saved,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterSave {
    /// Proceed with closing the window via [`Lifecycle::begin_finish`].
    Finish,
    /// Schedule another save because this save failed or the user edited fields while it ran.
    SaveLater,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterAttachment {
    /// Proceed with closing the window via [`Lifecycle::begin_finish`].
    Finish,
    /// Cancel closing and display this error because the attachment change failed.
    Stop(Text),
    Nothing,
}

/// Coordinates save, attachment, send, and close operations for one composer window.
#[derive(Debug, Clone)]
pub struct Lifecycle {
    /// Tracks drafts created by this window so closing without edits deletes them.
    created_here: bool,
    /// Tracks whether the user edited the draft since opening the window.
    edited: bool,
    /// Tracks whether fields changed since the last save started.
    dirty: bool,
    /// Indicates that an engine save, send, or close call is in flight.
    saving: bool,
    /// Counts in-flight attachment updates; closing or sending waits until all finish.
    attaching: usize,
    save_state: SaveState,
    /// Pending close action waiting on any in-flight save or attachment update.
    finishing: Option<Finish>,
    /// Last draft state submitted to the engine; unparseable address fields keep their saved values.
    saved: Written,
    /// The fields opened with recipients the draft doesn't hold ([`Opening::recipients`]),
    /// and nothing was saved since. The draft is then still what another client wrote,
    /// which has them: once the fields read, they are saved even if they say what
    /// `saved` does, so that taking such a recipient out is a change like any other.
    unfinished: bool,
}

impl Lifecycle {
    pub fn new(opening: &Opening) -> Self {
        Lifecycle {
            created_here: opening.created_here,
            edited: false,
            dirty: false,
            saving: false,
            attaching: 0,
            save_state: SaveState::Unchanged,
            finishing: None,
            saved: Written::of(&opening.draft),
            unfinished: {
                let content = &opening.draft.content;
                opening.recipients
                    != [&content.to, &content.cc, &content.bcc].map(|list| format_addresses(list))
            },
        }
    }

    /// Whether `written` is to be saved: `parsed` tells that every recipient field read.
    fn unsaved(&self, written: &Written, parsed: bool) -> bool {
        *written != self.saved || (self.unfinished && parsed)
    }

    /// Returns the last draft state submitted to the engine.
    pub fn saved(&self) -> &Written {
        &self.saved
    }

    /// Returns the active finish action once the window starts closing and fields become read-only.
    pub fn ending(&self) -> Option<Finish> {
        self.finishing
    }

    /// Parses the current fields for `from`; invalid address fields retain their last saved values and return an error.
    pub fn written(&self, fields: Fields, from: IdentityId) -> (Written, Option<FieldError>) {
        let mut problem = None;
        let mut field = |field: Field, text: &str, saved: &[Address]| match parse_addresses(text) {
            Ok(list) => list,
            Err(e) => {
                problem.get_or_insert((field, error_text(&e).into()));
                saved.to_vec()
            }
        };
        let saved = &self.saved.content;
        let to = field(Field::To, fields.to, &saved.to);
        let cc = field(Field::Cc, fields.cc, &saved.cc);
        let bcc = field(Field::Bcc, fields.bcc, &saved.bcc);
        let content = DraftContent {
            subject: fields.subject.to_string(),
            to,
            cc,
            bcc,
            body: fields.body,
            // Preserve the existing quote; `DraftChanges::all` leaves it unchanged.
            quote: None,
        };
        let written = Written {
            from,
            content,
            quoted: fields.quoted,
        };
        (written, problem)
    }

    /// Records a user edit and returns whether to schedule a save after [`SAVE_DELAY`] via [`Self::begin_save`].
    /// Returns `false` if the window is already closing and ignores further edits.
    pub fn changed(&mut self) -> bool {
        if self.finishing.is_some() {
            return false;
        }
        self.edited = true;
        self.dirty = true;
        true
    }

    /// Returns whether a background save can start now, avoiding reads when idle, busy, or closing.
    pub fn save_due(&self) -> bool {
        !self.saving && self.dirty && self.finishing.is_none()
    }

    /// Starts saving `written` if a save is due ([`Self::save_due`]) and the fields differ from the last save.
    /// `parsed` tells that every recipient field read ([`Self::written`] found no problem).
    pub fn begin_save(&mut self, written: Written, parsed: bool) -> Option<Written> {
        if !self.save_due() {
            return None;
        }
        self.dirty = false;
        if !self.unsaved(&written, parsed) {
            return None;
        }
        self.saving = true;
        Some(written)
    }

    pub fn save_ended(&mut self, written: Written, result: Result<(), String>) -> AfterSave {
        self.saving = false;
        match result {
            Ok(()) => {
                self.saved = written;
                self.unfinished = false;
                self.save_state = SaveState::Saved;
            }
            Err(e) => {
                self.dirty = true;
                self.save_state = SaveState::Failed(e);
            }
        }
        if self.finishing.is_some() {
            if self.busy() {
                AfterSave::Nothing
            } else {
                AfterSave::Finish
            }
        } else if self.dirty {
            AfterSave::SaveLater
        } else {
            AfterSave::Nothing
        }
    }

    /// Starts an attachment update, returning `false` if the window is already closing.
    pub fn begin_attachment(&mut self) -> bool {
        if self.finishing.is_some() {
            return false;
        }
        self.edited = true;
        self.attaching += 1;
        true
    }

    /// Completes an attachment update and resumes a pending close, or cancels it if the update failed.
    pub fn attachment_ended(&mut self, failed: bool) -> AfterAttachment {
        self.attaching -= 1;
        let Some(how) = self.finishing else {
            return AfterAttachment::Nothing;
        };
        if failed && how != Finish::Discard {
            self.finishing = None;
            AfterAttachment::Stop(Text::key(match how {
                Finish::Send => "composer.error.not_sent_attachments",
                _ => "composer.error.left_open_attachments",
            }))
        } else if self.busy() {
            AfterAttachment::Nothing
        } else {
            AfterAttachment::Finish
        }
    }

    fn busy(&self) -> bool {
        self.saving || self.attaching > 0
    }

    /// Returns whether the draft was created here and never edited.
    fn untouched(&self) -> bool {
        self.created_here && !self.edited
    }

    /// Determines how to handle a close request given whether any address field is invalid (`unparsed`).
    /// Clean closes still run through [`Self::finish`] so [`Steps::drop_images`] removes unused images.
    pub fn close(&self, unparsed: bool) -> Closing {
        if self.finishing.is_some() {
            Closing::Wait
        } else if unparsed && self.edited {
            // Unparseable fields are never saved (saved addresses always re-parse via `format_addresses`),
            // so closing would silently discard what the user typed. Nothing was typed in a
            // window left as it opened: what doesn't parse came with a draft another client
            // wrote, which closing leaves as it was.
            Closing::Fix
        } else {
            Closing::Finish
        }
    }

    /// Begins finishing the window with `how`, returning `true` if [`Self::begin_finish`] can run immediately
    /// or `false` if it must wait for in-flight saves or attachments.
    pub fn finish(&mut self, how: Finish) -> bool {
        if self.finishing.is_some() {
            return false;
        }
        self.finishing = Some(how);
        !self.busy()
    }

    /// Computes the final [`Steps`] for `written`; run them in order, then call [`Self::finish_ended`].
    pub fn begin_finish(&mut self, written: &Written, parsed: bool) -> Option<Steps> {
        let how = self.finishing?;
        self.saving = true;
        Some(steps(how, self.untouched(), self.unsaved(written, parsed)))
    }

    /// Records the result of running the final steps; returns an error message if the window must stay open.
    pub fn finish_ended(&mut self, result: Result<(), String>) -> Result<(), Text> {
        self.saving = false;
        let Err(e) = result else {
            return Ok(());
        };
        let how = self.finishing.take();
        let key = match how {
            Some(Finish::Send) => "composer.error.send",
            Some(Finish::Discard) => "composer.error.discard",
            Some(Finish::Close) | None => "composer.error.save",
        };
        Err(Text::key(key).arg("error", e))
    }

    /// Returns the save status to display in the composer footer, if any.
    pub fn status(&self) -> Option<SaveStatus> {
        let ending = self.finishing.is_some();
        match (&self.save_state, self.saving && !ending) {
            (_, true) => Some(SaveStatus::Saving),
            (SaveState::Saved, _) if !self.dirty => Some(SaveStatus::Saved),
            (SaveState::Failed(e), _) => Some(SaveStatus::Failed(e.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closing {
    /// Wait for the active finish operation to complete and close the window.
    Wait,
    /// Keep the window open so the user can fix an invalid address field.
    Fix,
    /// Run [`Lifecycle::finish`] with [`Finish::Close`] to save pending edits or delete an untouched draft.
    Finish,
}

/// Engine operations to run in sequence when finishing a composer window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steps {
    /// Delete the draft instead of saving or sending.
    pub delete: bool,
    /// Save the current fields to the draft.
    pub save: bool,
    pub send: bool,
    /// Remove unreferenced images when closing, because closing discards the undo stack that could
    /// restore them. Skipped when sending, because sending deletes the draft on success and must
    /// preserve undo history if sending fails.
    pub drop_images: bool,
}

impl Steps {
    /// Executes the enabled finish steps on `editor`'s draft.
    pub async fn run(
        self,
        client: &MailClient,
        editor: &DraftEditor,
        written: Written,
    ) -> catmail_core::Result<()> {
        let draft = editor.draft();
        if self.delete {
            return client.delete_draft(draft).await;
        }
        if self.save {
            editor.update(written.changes()).await?;
        }
        if self.drop_images
            && let Err(e) = editor.drop_unshown_images().await
        {
            // Keep orphaned images until the next close so nothing is lost.
            tracing::warn!(draft = %draft, "couldn't remove the images taken out of the text: {e}");
        }
        if self.send {
            editor.send().await?;
        }
        Ok(())
    }
}

fn steps(how: Finish, untouched: bool, unsaved: bool) -> Steps {
    // An untouched reply still sends without requiring edits.
    let delete = how == Finish::Discard || (how == Finish::Close && untouched);
    Steps {
        delete,
        save: !delete && unsaved,
        send: how == Finish::Send,
        drop_images: how == Finish::Close && !delete,
    }
}

/// Tracks open composer windows by draft ID so reopening a draft focuses its existing window
/// instead of opening a duplicate. `W` is the frontend's window handle.
#[derive(Debug)]
pub struct OpenComposers<W> {
    windows: HashMap<DraftId, W>,
    /// Tracks requests currently creating or loading a draft so repeated opens are ignored.
    opening: HashSet<ComposeFrom>,
    /// Notifies [`Self::close_all`] once every open composer closes or one blocks shutdown.
    closing_all: Option<oneshot::Sender<bool>>,
}

impl<W> Default for OpenComposers<W> {
    fn default() -> Self {
        OpenComposers {
            windows: HashMap::new(),
            opening: HashSet::new(),
            closing_all: None,
        }
    }
}

impl<W: Clone> OpenComposers<W> {
    pub fn window(&self, draft: DraftId) -> Option<W> {
        self.windows.get(&draft).cloned()
    }

    /// Marks `from` as loading, returning `false` if it is already opening.
    pub fn begin_opening(&mut self, from: ComposeFrom) -> bool {
        self.opening.insert(from)
    }

    /// Clears the loading mark after the draft finishes opening or fails to load.
    pub fn end_opening(&mut self, from: ComposeFrom) {
        self.opening.remove(&from);
    }

    pub fn insert(&mut self, draft: DraftId, window: W) {
        self.windows.insert(draft, window);
    }

    /// Returns `true` when no composer windows are open (some may still be loading).
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Removes `draft`'s closed window and completes [`Self::close_all`] if none remain.
    pub fn remove(&mut self, draft: DraftId) {
        self.windows.remove(&draft);
        if self.windows.is_empty()
            && let Some(closed) = self.closing_all.take()
        {
            closed.send(true).ok();
        }
    }

    /// Cancels [`Self::close_all`] and reports failure because a window stayed open.
    pub fn stop_closing_all(&mut self) {
        if let Some(closed) = self.closing_all.take() {
            closed.send(false).ok();
        }
    }

    /// Requests every open window to save and close cleanly, returning the window handles and a
    /// receiver that resolves to `true` when all close or `false` if any window stays open.
    pub fn close_all(&mut self) -> (Vec<W>, oneshot::Receiver<bool>) {
        let (closed, answer) = oneshot::channel();
        if self.windows.is_empty() {
            closed.send(true).ok();
            return (Vec::new(), answer);
        }
        self.closing_all = Some(closed);
        (self.windows.values().cloned().collect(), answer)
    }
}

#[cfg(test)]
mod tests {
    use catmail_core::Attribution;

    use super::*;

    #[test]
    fn closing_waits_fixes_or_finishes() {
        let mut life = lifecycle();
        // Nothing typed here: what doesn't parse is another client's, and stays there.
        assert_eq!(life.close(true), Closing::Finish);
        // Also in a window of a draft made before.
        life.created_here = false;
        assert_eq!(life.close(true), Closing::Finish);
        life.changed();
        assert_eq!(life.close(true), Closing::Fix);
        // Clean closes still run through the finish steps to drop unused images.
        assert_eq!(life.close(false), Closing::Finish);
        assert!(life.finish(Finish::Close));
        assert_eq!(life.close(true), Closing::Wait);
    }

    #[test]
    fn the_window_ends_with_these_calls() {
        let steps_are = |delete, save, send, drop_images| Steps {
            delete,
            save,
            send,
            drop_images,
        };
        #[rustfmt::skip]
        let cases = [
            // how, untouched, unsaved
            (Finish::Close, false, false, steps_are(false, false, false, true)),
            (Finish::Close, false, true, steps_are(false, true, false, true)),
            (Finish::Close, true, false, steps_are(true, false, false, false)),
            (Finish::Send, false, true, steps_are(false, true, true, false)),
            // An untouched reply still sends.
            (Finish::Send, true, false, steps_are(false, false, true, false)),
            (Finish::Discard, false, true, steps_are(true, false, false, false)),
        ];
        for (how, untouched, unsaved, expected) in cases {
            assert_eq!(
                steps(how, untouched, unsaved),
                expected,
                "{how:?} {untouched} {unsaved}"
            );
        }
    }

    fn lifecycle() -> Lifecycle {
        Lifecycle {
            created_here: true,
            edited: false,
            dirty: false,
            saving: false,
            attaching: 0,
            save_state: SaveState::Unchanged,
            finishing: None,
            saved: Written {
                from: IdentityId(1),
                content: DraftContent::default(),
                quoted: false,
            },
            unfinished: false,
        }
    }

    fn with_subject(subject: &str) -> Written {
        Written {
            from: IdentityId(1),
            content: DraftContent {
                subject: subject.into(),
                ..DraftContent::default()
            },
            quoted: false,
        }
    }

    #[test]
    fn a_send_waits_for_the_save_in_flight() {
        let mut life = lifecycle();
        assert!(life.changed());
        let saving = life.begin_save(with_subject("a"), true).unwrap();
        // The user edits and sends before the in-flight save finishes.
        assert!(life.changed());
        assert!(!life.finish(Finish::Send));
        // Further edits are ignored once closing starts.
        assert!(!life.changed());
        assert_eq!(life.save_ended(saving, Ok(())), AfterSave::Finish);
        let steps = life.begin_finish(&with_subject("ab"), true).unwrap();
        assert_eq!(
            steps,
            Steps {
                delete: false,
                save: true,
                send: true,
                drop_images: false,
            }
        );
        assert_eq!(life.finish_ended(Ok(())), Ok(()));
    }

    #[test]
    fn one_save_at_a_time_and_a_failed_one_again() {
        let mut life = lifecycle();
        life.changed();
        let saving = life.begin_save(with_subject("a"), true).unwrap();
        life.changed();
        assert_eq!(life.begin_save(with_subject("ab"), true), None);
        assert_eq!(
            life.status().map(|s| s.text()),
            Some(Text::key("composer.status.saving"))
        );
        assert_eq!(
            life.save_ended(saving, Err("Offline.".into())),
            AfterSave::SaveLater
        );
        assert_eq!(
            life.status().map(|s| s.text()),
            Some(Text::key("composer.status.not_saved").arg("error", "Offline."))
        );
        let saving = life.begin_save(with_subject("ab"), true).unwrap();
        assert_eq!(life.save_ended(saving, Ok(())), AfterSave::Nothing);
        assert_eq!(
            life.status().map(|s| s.text()),
            Some(Text::key("composer.status.saved"))
        );
        // Matching saved content triggers no new save.
        life.changed();
        assert_eq!(life.begin_save(with_subject("ab"), true), None);
    }

    #[test]
    fn a_failed_attachment_stops_the_send_waiting_for_it() {
        let mut life = lifecycle();
        assert!(life.begin_attachment());
        assert!(!life.finish(Finish::Send));
        assert_eq!(
            life.attachment_ended(true),
            AfterAttachment::Stop(Text::key("composer.error.not_sent_attachments"))
        );
        assert_eq!(life.ending(), None);
        // Discarding proceeds even when an attachment fails.
        assert!(life.begin_attachment());
        assert!(!life.finish(Finish::Discard));
        assert_eq!(life.attachment_ended(true), AfterAttachment::Finish);
    }

    #[test]
    fn an_untouched_draft_goes_with_its_window() {
        let mut life = lifecycle();
        let fields = life.saved().clone();
        assert_eq!(life.close(false), Closing::Finish);
        assert!(life.finish(Finish::Close));
        let steps = life.begin_finish(&fields, true).unwrap();
        assert!(steps.delete);
        assert_eq!(
            life.finish_ended(Err("gone".into())),
            Err(Text::key("composer.error.save").arg("error", "gone"))
        );
        assert_eq!(life.ending(), None);
    }

    #[test]
    fn an_address_that_doesnt_parse_keeps_the_saved_one() {
        let mut life = lifecycle();
        life.saved.content.to = parse_addresses("a@example.com").unwrap();
        let fields = Fields {
            to: "not an address <",
            cc: "b@example.com",
            bcc: "",
            subject: "Hi",
            body: DraftBody::default(),
            quoted: true,
        };
        let (written, problem) = life.written(fields, IdentityId(2));
        assert_eq!(written.content.to, life.saved.content.to);
        assert_eq!(written.content.cc[0].email, "b@example.com");
        assert_eq!(written.from, IdentityId(2));
        assert!(written.quoted);
        assert_eq!(problem.map(|(field, _)| field), Some(Field::To));
        life.changed();
        assert_eq!(life.close(true), Closing::Fix);
    }

    #[test]
    fn taking_out_a_recipient_the_draft_doesnt_hold_is_saved() {
        let as_saved = || lifecycle().saved;
        let mut life = lifecycle();
        life.unfinished = true;
        // The field doesn't read yet: nothing to save.
        life.changed();
        assert_eq!(life.begin_save(as_saved(), false), None);
        // It reads, and says what the draft holds: the other client's draft holds more.
        life.changed();
        let saving = life.begin_save(as_saved(), true).expect("a save");
        life.save_ended(saving, Ok(()));
        // The draft is what was written here now.
        life.changed();
        assert_eq!(life.begin_save(as_saved(), true), None);

        // Closing right after taking it out saves too.
        let mut life = lifecycle();
        life.unfinished = true;
        life.changed();
        assert!(life.finish(Finish::Close));
        let steps = life.begin_finish(&as_saved(), true).unwrap();
        assert_eq!(steps, super::steps(Finish::Close, false, true));
    }

    #[test]
    fn a_field_opens_with_its_addresses_and_then_what_isnt_one_yet() {
        let saved = parse_addresses("Bob <bob@example.com>").unwrap();
        let unfinished = ["carol".to_owned(), "dave@".to_owned()];
        assert_eq!(
            recipients_text(&saved, &unfinished),
            "Bob <bob@example.com>, carol, dave@"
        );
        assert_eq!(recipients_text(&[], &unfinished[..1]), "carol");
        assert_eq!(recipients_text(&saved, &[]), "Bob <bob@example.com>");
        assert_eq!(recipients_text(&[], &[]), "");
    }

    #[test]
    fn the_quote_goes_with_the_save_that_takes_it_out() {
        let mut written = with_subject("Re: Hi");
        written.quoted = true;
        let kept = written.clone().changes();
        assert_eq!(kept.quote, None, "left as it is");
        assert_eq!(kept.subject.as_deref(), Some("Re: Hi"));
        written.quoted = false;
        let out = written.changes();
        assert_eq!(out.quote, Some(None));
        assert_eq!(out.subject.as_deref(), Some("Re: Hi"));
    }

    #[test]
    fn the_quotes_bar_says_whose_or_that_it_is_forwarded() {
        let mut quote = Quote {
            head: QuoteHead::Reply(Attribution {
                from: Some("A <a@example.com>".into()),
                date: Some("2026-11-03 10:00".into()),
            }),
            text: String::new(),
            html: None,
        };
        assert_eq!(
            quote_heading(&quote),
            "On 2026-11-03 10:00, A <a@example.com> wrote:"
        );
        quote.head = QuoteHead::Forward(Vec::new());
        assert_eq!(
            quote_heading(&quote),
            Text::key("composer.forwarded_message")
        );
    }

    #[test]
    fn no_recipient_is_not_sendable() {
        let written = with_subject("Hi");
        assert_eq!(
            unsendable(&written, None).map(|(field, _)| field),
            Some(Field::To)
        );
    }

    #[test]
    fn close_all_answers_when_the_last_window_goes_or_one_stays() {
        let mut open = OpenComposers::<u32>::default();
        let (windows, mut answer) = open.close_all();
        assert!(windows.is_empty());
        assert_eq!(answer.try_recv(), Ok(Some(true)));

        open.insert(DraftId(1), 1);
        open.insert(DraftId(2), 2);
        let (windows, mut answer) = open.close_all();
        assert_eq!(windows.len(), 2);
        open.remove(DraftId(1));
        assert_eq!(answer.try_recv(), Ok(None));
        open.remove(DraftId(2));
        assert_eq!(answer.try_recv(), Ok(Some(true)));

        open.insert(DraftId(3), 3);
        let (_, mut answer) = open.close_all();
        open.stop_closing_all();
        assert_eq!(answer.try_recv(), Ok(Some(false)));
    }

    #[test]
    fn editing_a_row_opens_its_draft() {
        use std::rc::Rc;

        use catmail_core::{DraftSummary, IdentityId, OutboxStatus};

        use crate::fixtures;

        let local = DraftSummary {
            id: DraftId(4),
            account_id: AccountId(1),
            identity: IdentityId(1),
            subject: String::new(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            text: String::new(),
            formatted: false,
            quote: None,
            attachments: Vec::new(),
            reply_to: None,
            in_reply_to: None,
            references: Vec::new(),
            outbox: None,
            on_server: false,
            upload_error: None,
            updated_at: 0,
        };
        assert_eq!(
            ComposeFrom::editing(&Row::Draft(Rc::new(local))),
            Some(ComposeFrom::Draft(DraftId(4)))
        );
        // The same message is a draft only where the list says another client left it.
        let message = fixtures::message(7, 1, 1);
        assert_eq!(
            ComposeFrom::editing(&Row::ServerDraft(message.clone().into())),
            Some(ComposeFrom::ServerDraft(MessageId(7)))
        );
        assert_eq!(ComposeFrom::editing(&Row::Message(message.into())), None);
        let queued = fixtures::outbox_entry(1, 1, OutboxStatus::Queued);
        assert_eq!(ComposeFrom::editing(&Row::Outbox(queued)), None);
    }

    #[test]
    fn a_draft_opens_once_at_a_time() {
        let mut open = OpenComposers::<u32>::default();
        let from = ComposeFrom::Draft(DraftId(1));
        assert!(open.begin_opening(from));
        assert!(!open.begin_opening(from));
        open.end_opening(from);
        assert!(open.begin_opening(from));
    }

    #[test]
    fn titles_and_sentences() {
        assert_eq!(window_title("  "), Text::key("composer.new_message"));
        assert_eq!(window_title(" Hi "), "Hi");
        let e = catmail_core::Error::DraftNotFound(DraftId(1));
        let text = error_text(&e);
        assert!(text.ends_with('.') && text.starts_with(char::is_uppercase));
    }
}
