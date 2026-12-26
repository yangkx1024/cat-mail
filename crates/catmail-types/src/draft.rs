use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Address, DraftAttachmentId, DraftId, IdentityId, MessageId, OutboxId};

/// Editable draft fields; combined with the sending identity, this represents
/// everything a draft update replaces.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftContent {
    pub subject: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Recipients who receive the message without appearing in headers.
    pub bcc: Vec<Address>,
    pub body: DraftBody,
    /// Quoted message included below the body in a reply or forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
}

impl DraftContent {
    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    /// Returns the full plain-text body as sent, combining body text and quote.
    pub fn text_as_sent(&self) -> String {
        match &self.quote {
            Some(quote) => quote.below(&self.body.text),
            None => self.body.text.clone(),
        }
    }
}

/// Draft body text and optional HTML. Plain text serves as the `text/plain` alternative
/// for formatted messages, so both fields are always replaced together.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftBody {
    /// Plain text. When `html` is present, this acts as the plain-text alternative.
    pub text: String,
    /// Formatted HTML from the composer, or `None` for plain text. Inline images
    /// reference draft attachments by `cid:` URL ([`DraftAttachment::content_id`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

impl DraftBody {
    /// Creates an unformatted plain-text body, as used by agents and the CLI.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            html: None,
        }
    }

    pub fn is_formatted(&self) -> bool {
        self.html.is_some()
    }
}

/// Quoted original message in a reply or forward, stored separately from the body
/// because the editor does not embed arbitrary HTML directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    /// Header block introducing the quote (reply attribution or forward headers).
    pub head: QuoteHead,
    pub text: String,
    /// Sanitized HTML of the original message (with any leading stylesheet), referencing
    /// inline images via `cid:` ([`DraftAttachment::content_id`]), or `None` for
    /// plain-text originals. Under [`QuoteHead::Verbatim`] it is the quote as the other
    /// client wrote it, attribution line and quote marks included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

/// Metadata introducing a quoted message and defining how it renders.
///
/// Replies render under an attribution line (`> ` in text, `<blockquote type="cite">`
/// in HTML). Forwards render verbatim under a header table. A quote another client wrote
/// ([`Verbatim`](Self::Verbatim)) renders as it is, with nothing put around it. Stored text values
/// (formatted via [`Attribution`], [`ForwardField::label`], and [`FORWARD_SEPARATOR`])
/// reflect the timestamp when the draft was created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteHead {
    Reply(Attribution),
    /// Original headers present on the message, in display order.
    Forward(Vec<(ForwardField, String)>),
    /// A quote another mail client wrote, in a draft taken from the Drafts folder: its
    /// attribution line and quote marks are part of the quote, which renders as it is.
    Verbatim,
}

/// Sender and timestamp for a reply's attribution line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    /// Sender formatted as `Name <address>`, or `None` if unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Send time formatted as `YYYY-MM-DD HH:MM` in the draft's original time zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

/// Header field shown in a forwarded message block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardField {
    From,
    Date,
    Subject,
    To,
    Cc,
}

/// Separator line placed above forwarded headers in plain text.
pub const FORWARD_SEPARATOR: &str = "---------- Forwarded message ---------";

impl Quote {
    /// Combines `text` above this quote as plain text.
    pub fn below(&self, text: &str) -> String {
        with_quote(text, &self.as_text())
    }

    /// Renders the quote as plain text: `> `-prefixed lines after an attribution for
    /// replies, header lines after the separator for forwards, or the text as it is for a
    /// quote another client wrote.
    pub fn as_text(&self) -> String {
        let text = self.text.trim_end();
        let mut out = String::new();
        match &self.head {
            QuoteHead::Reply(attribution) => {
                let _ = writeln!(out, "{attribution}");
                for line in text.lines() {
                    out.push('>');
                    if !line.is_empty() {
                        out.push(' ');
                        out.push_str(line);
                    }
                    out.push('\n');
                }
            }
            QuoteHead::Forward(headers) => {
                out.push_str(FORWARD_SEPARATOR);
                out.push('\n');
                for (field, value) in headers {
                    let _ = writeln!(out, "{}: {value}", field.label());
                }
                out.push('\n');
                if !text.is_empty() {
                    out.push_str(text);
                    out.push('\n');
                }
            }
            QuoteHead::Verbatim => {
                out.push_str(text);
                out.push('\n');
            }
        }
        out
    }
}

impl QuoteHead {
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let (attribution, headers) = match self {
            QuoteHead::Reply(Attribution { from, date }) => {
                (Some(from.iter_mut().chain(date)), None)
            }
            QuoteHead::Forward(headers) => (None, Some(headers.iter_mut().map(|(_, v)| v))),
            QuoteHead::Verbatim => (None, None),
        };
        attribution
            .into_iter()
            .flatten()
            .chain(headers.into_iter().flatten())
    }
}

/// Formats as `On 2026-10-19 14:05, A <a@example.com> wrote:`.
impl std::fmt::Display for Attribution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(date) = &self.date {
            write!(f, "On {date}, ")?;
        }
        let from = self.from.as_deref().unwrap_or("someone");
        write!(f, "{from} wrote:")
    }
}

impl ForwardField {
    pub fn label(self) -> &'static str {
        match self {
            ForwardField::From => "From",
            ForwardField::Date => "Date",
            ForwardField::Subject => "Subject",
            ForwardField::To => "To",
            ForwardField::Cc => "Cc",
        }
    }
}

/// Appends `quote` below `text` separated by a blank line.
fn with_quote(text: &str, quote: &str) -> String {
    let mut out = text.trim_end().to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(quote);
    out
}

/// Partial update to a draft; `None` leaves a field unchanged so concurrent edits to
/// other fields are preserved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftChanges {
    pub from: Option<IdentityId>,
    pub subject: Option<String>,
    pub to: Option<Vec<Address>>,
    pub cc: Option<Vec<Address>>,
    pub bcc: Option<Vec<Address>>,
    /// Replaces the entire body; passing [`DraftBody::plain`] removes HTML formatting.
    pub body: Option<DraftBody>,
    /// `Some(None)` removes the quote.
    pub quote: Option<Option<Quote>>,
}

impl DraftChanges {
    /// Replaces all user-editable fields while preserving the existing quote
    /// (`content.quote` is ignored) so auto-save does not resend large quotes.
    pub fn all(from: IdentityId, content: DraftContent) -> Self {
        let DraftContent {
            subject,
            to,
            cc,
            bcc,
            body,
            quote: _,
        } = content;
        Self {
            from: Some(from),
            subject: Some(subject),
            to: Some(to),
            cc: Some(cc),
            bcc: Some(bcc),
            body: Some(body),
            quote: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Applies these changes to `content` and returns the new identity if specified.
    pub fn apply(self, content: &mut DraftContent) -> Option<IdentityId> {
        let Self {
            from,
            subject,
            to,
            cc,
            bcc,
            body,
            quote,
        } = self;
        fn replace<T>(field: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *field = value;
            }
        }
        replace(&mut content.subject, subject);
        replace(&mut content.to, to);
        replace(&mut content.cc, cc);
        replace(&mut content.bcc, bcc);
        replace(&mut content.body, body);
        replace(&mut content.quote, quote);
        from
    }
}

/// Recipient and intro text parameters when forwarding a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Forwarding {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub text: String,
    /// Attaches the raw original message as `message/rfc822` (named `<subject>.eml`)
    /// instead of quoting it, preserving all headers and MIME structure.
    pub as_attachment: bool,
}

/// Relationship between a new draft and the original message it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Quotes the body and copies inline images.
    Reply,
    /// Quotes the body and copies inline images and file attachments.
    Forward,
    /// Attaches the raw message ([`Forwarding::as_attachment`]).
    ForwardAttached,
}

impl Forwarding {
    pub fn answer(&self) -> Answer {
        if self.as_attachment {
            Answer::ForwardAttached
        } else {
            Answer::Forward
        }
    }

    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }
}

/// Message being composed, stored locally and synced to the server's Drafts folder
/// before sending through the outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub id: DraftId,
    pub account_id: AccountId,
    pub identity: IdentityId,
    #[serde(flatten)]
    pub content: DraftContent,
    pub attachments: Vec<DraftAttachment>,
    /// Original message ID if still stored locally.
    pub reply_to: Option<MessageId>,
    /// `Message-ID` values (without angle brackets) for `In-Reply-To` and `References`,
    /// preserved even if the original message is deleted.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Outbox entry ID while queued for sending; edits are locked until cancelled and the
    /// draft is deleted once sent.
    pub outbox: Option<OutboxId>,
    /// Whether the server's Drafts folder holds this version. Uploads during the next
    /// sync or replay if the account has a Drafts folder.
    pub on_server: bool,
    /// Last server refusal error until a draft upload succeeds.
    pub upload_error: Option<String>,
    /// Last update time as a Unix timestamp in seconds.
    pub updated_at: i64,
}

/// Lightweight draft summary for list views, omitting body and quote HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSummary {
    pub id: DraftId,
    pub account_id: AccountId,
    pub identity: IdentityId,
    pub subject: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    /// Plain text written by the user ([`DraftBody::text`]).
    pub text: String,
    /// Whether the draft has HTML formatting ([`DraftBody::html`]).
    pub formatted: bool,
    /// Plain-text quote ([`Quote::as_text`]).
    pub quote: Option<String>,
    pub attachments: Vec<DraftAttachment>,
    pub reply_to: Option<MessageId>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub outbox: Option<OutboxId>,
    pub on_server: bool,
    pub upload_error: Option<String>,
    pub updated_at: i64,
}

impl DraftSummary {
    /// Returns the full plain-text body as sent, combining user text and quote.
    pub fn text_as_sent(&self) -> String {
        match &self.quote {
            Some(quote) => with_quote(&self.text, quote),
            None => self.text.clone(),
        }
    }

    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }
}

impl From<&Draft> for DraftSummary {
    fn from(d: &Draft) -> Self {
        let c = &d.content;
        Self {
            id: d.id,
            account_id: d.account_id,
            identity: d.identity,
            subject: c.subject.clone(),
            to: c.to.clone(),
            cc: c.cc.clone(),
            bcc: c.bcc.clone(),
            text: c.body.text.clone(),
            formatted: c.body.is_formatted(),
            quote: c.quote.as_ref().map(Quote::as_text),
            attachments: d.attachments.clone(),
            reply_to: d.reply_to,
            in_reply_to: d.in_reply_to.clone(),
            references: d.references.clone(),
            outbox: d.outbox,
            on_server: d.on_server,
            upload_error: d.upload_error.clone(),
            updated_at: d.updated_at,
        }
    }
}

/// File attached to a draft. Contents are copied into the blob store when attached, so
/// later edits or deletions of the source file do not affect the draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub id: DraftAttachmentId,
    pub filename: String,
    /// Lowercase `type/subtype` MIME type.
    pub mime_type: String,
    pub size: u64,
    /// `Content-ID` for an inline image referenced via `cid:` in the draft HTML; included
    /// in the sent message only while referenced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
}

impl DraftAttachment {
    /// Returns `true` if this is an inline HTML image rather than a file attachment.
    pub fn in_text(&self) -> bool {
        self.content_id.is_some()
    }
}

/// File input for attaching to a draft: either a local path copied on attach, or raw
/// bytes provided directly (such as by an agent without filesystem access).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewFile {
    Path(std::path::PathBuf),
    Content {
        /// Attachment filename (not a filesystem path).
        name: String,
        /// Shared bytes (`Bytes`) so cloning avoids copying and callers can retain a
        /// copy across failed calls.
        content: bytes::Bytes,
    },
}

impl NewFile {
    pub fn name(&self) -> String {
        match self {
            NewFile::Path(path) => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            NewFile::Content { name, .. } => name.clone(),
        }
    }

    /// Returns the path or filename used in error messages.
    pub fn describe(&self) -> String {
        match self {
            NewFile::Path(path) => path.display().to_string(),
            NewFile::Content { name, .. } => name.clone(),
        }
    }
}

impl From<std::path::PathBuf> for NewFile {
    fn from(path: std::path::PathBuf) -> Self {
        NewFile::Path(path)
    }
}

impl From<&std::path::PathBuf> for NewFile {
    fn from(path: &std::path::PathBuf) -> Self {
        NewFile::Path(path.clone())
    }
}

impl From<&std::path::Path> for NewFile {
    fn from(path: &std::path::Path) -> Self {
        NewFile::Path(path.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_body_takes_the_formatting_off() {
        let formatted = DraftBody {
            text: "Hi\n".into(),
            html: Some("<p><b>Hi</b></p>".into()),
        };
        let mut content = DraftContent {
            body: formatted.clone(),
            ..DraftContent::default()
        };
        DraftChanges {
            subject: Some("Re: x".into()),
            ..DraftChanges::default()
        }
        .apply(&mut content);
        assert_eq!(content.body, formatted);
        DraftChanges {
            body: Some(DraftBody::plain("Bye\n")),
            ..DraftChanges::default()
        }
        .apply(&mut content);
        assert_eq!(content.body, DraftBody::plain("Bye\n"));
    }

    fn quote(head: QuoteHead) -> Quote {
        Quote {
            head,
            text: "hi\n\n> earlier\n\n".into(),
            html: None,
        }
    }

    fn reply() -> Quote {
        quote(QuoteHead::Reply(Attribution {
            from: Some("A".into()),
            date: Some("2026-11-02 09:30".into()),
        }))
    }

    #[test]
    fn a_verbatim_quote_is_its_text_as_written() {
        let quote = Quote {
            head: QuoteHead::Verbatim,
            text: "On Monday A wrote:\n> earlier\n\n".into(),
            html: None,
        };
        assert_eq!(quote.as_text(), "On Monday A wrote:\n> earlier\n");
        assert_eq!(
            quote.below("Thanks\n"),
            "Thanks\n\nOn Monday A wrote:\n> earlier\n"
        );
        let json = serde_json::to_string(&quote.head).unwrap();
        assert_eq!(json, "\"verbatim\"");
        assert_eq!(
            serde_json::from_str::<QuoteHead>(&json).unwrap(),
            QuoteHead::Verbatim
        );
    }

    #[test]
    fn a_reply_quotes_the_text_below_the_body() {
        let mut content = DraftContent {
            body: DraftBody::plain("Thanks\n\n"),
            quote: Some(reply()),
            ..DraftContent::default()
        };
        assert_eq!(
            content.text_as_sent(),
            "Thanks\n\nOn 2026-11-02 09:30, A wrote:\n> hi\n>\n> > earlier\n"
        );
        content.body = DraftBody::default();
        assert_eq!(
            content.text_as_sent(),
            "On 2026-11-02 09:30, A wrote:\n> hi\n>\n> > earlier\n"
        );
    }

    #[test]
    fn an_attribution_says_what_it_knows() {
        let mut attribution = Attribution {
            from: Some("A <a@example.com>".into()),
            date: Some("2026-11-02 09:30".into()),
        };
        assert_eq!(
            attribution.to_string(),
            "On 2026-11-02 09:30, A <a@example.com> wrote:"
        );
        attribution.date = None;
        assert_eq!(attribution.to_string(), "A <a@example.com> wrote:");
        assert_eq!(Attribution::default().to_string(), "someone wrote:");
    }

    #[test]
    fn a_forward_carries_the_text_as_it_was_below_its_headers() {
        let mut content = DraftContent {
            body: DraftBody::plain("FYI"),
            quote: Some(quote(QuoteHead::Forward(vec![
                (ForwardField::From, "A".into()),
                (ForwardField::Subject, "Hi".into()),
            ]))),
            ..DraftContent::default()
        };
        assert_eq!(
            content.text_as_sent(),
            "FYI\n\n---------- Forwarded message ---------\nFrom: A\nSubject: Hi\n\n\
             hi\n\n> earlier\n"
        );
        content.quote.as_mut().unwrap().head = QuoteHead::Forward(Vec::new());
        assert_eq!(
            content.text_as_sent(),
            "FYI\n\n---------- Forwarded message ---------\n\nhi\n\n> earlier\n"
        );
    }

    #[test]
    fn a_quote_reads_back_as_it_was_written() {
        let forward = quote(QuoteHead::Forward(vec![(ForwardField::Cc, "B".into())]));
        for quote in [reply(), forward] {
            let json = serde_json::to_string(&quote).unwrap();
            assert_eq!(
                serde_json::from_str::<Quote>(&json).unwrap(),
                quote,
                "{json}"
            );
        }
    }

    #[test]
    fn every_value_of_a_head_can_be_changed() {
        let mut head = reply().head;
        head.values_mut().for_each(|v| v.push('!'));
        assert_eq!(
            head,
            QuoteHead::Reply(Attribution {
                from: Some("A!".into()),
                date: Some("2026-11-02 09:30!".into()),
            })
        );
        let mut head = QuoteHead::Forward(vec![(ForwardField::To, "B".into())]);
        head.values_mut().for_each(|v| v.push('!'));
        assert_eq!(
            head,
            QuoteHead::Forward(vec![(ForwardField::To, "B!".into())])
        );
    }

    #[test]
    fn a_summary_says_what_is_sent() {
        let draft = Draft {
            id: DraftId(1),
            account_id: AccountId(1),
            identity: IdentityId(1),
            content: DraftContent {
                body: DraftBody {
                    text: "Thanks".into(),
                    html: Some("<p><b>Thanks</b></p>".into()),
                },
                quote: Some(Quote {
                    html: Some("<p>hi</p>".into()),
                    ..reply()
                }),
                ..DraftContent::default()
            },
            attachments: Vec::new(),
            reply_to: None,
            in_reply_to: None,
            references: Vec::new(),
            outbox: None,
            on_server: false,
            upload_error: None,
            updated_at: 0,
        };
        let summary = DraftSummary::from(&draft);
        assert!(summary.formatted);
        assert_eq!(summary.text_as_sent(), draft.content.text_as_sent());
    }

    #[test]
    fn the_quote_changes_only_when_given() {
        let mut content = DraftContent {
            quote: Some(reply()),
            ..DraftContent::default()
        };
        DraftChanges {
            body: Some(DraftBody::plain("new")),
            ..DraftChanges::default()
        }
        .apply(&mut content);
        assert!(content.quote.is_some());
        // An editor saves only editable fields, leaving the quote intact.
        DraftChanges::all(IdentityId(1), DraftContent::default()).apply(&mut content);
        assert!(content.quote.is_some());
        DraftChanges {
            quote: Some(None),
            ..DraftChanges::default()
        }
        .apply(&mut content);
        assert_eq!(content.quote, None);
    }
}
