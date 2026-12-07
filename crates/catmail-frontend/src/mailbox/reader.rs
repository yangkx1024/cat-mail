//! Reading pane metadata: formatted headers, recipient summaries, and file attachments.

use std::path::PathBuf;

use catmail_core::{Address, Attachment, Message, MessageSummary};

use crate::format;
use crate::i18n::Text;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Header {
    raw_subject: Option<String>,
    /// Sender display name, or email address if no display name is present.
    pub sender: String,
    /// Sender email address when `sender` holds the display name.
    pub sender_email: Option<String>,
    /// Email address used to pick a consistent avatar color.
    pub sender_key: String,
    to_names: Text,
    cc_names: Text,
    /// Unix timestamp of the Date header, formatted using the user's current clock.
    pub date: Option<i64>,
    /// Non-empty address headers (`From`, `To`, `Cc`, `Reply-To`) paired with translation keys.
    addresses: Vec<(&'static str, String)>,
}

impl Header {
    pub fn of(message: &Message) -> Self {
        Self::with_reply_to(&message.summary, &message.reply_to)
    }

    /// Builds a header from a summary while the full message loads (omits `Reply-To`).
    pub fn of_summary(summary: &MessageSummary) -> Self {
        Self::with_reply_to(summary, &[])
    }

    fn with_reply_to(summary: &MessageSummary, reply_to: &[Address]) -> Self {
        let addresses = [
            ("field.from", format::addresses(&summary.from)),
            ("field.to", format::addresses(&summary.to)),
            ("field.cc", format::addresses(&summary.cc)),
            ("field.reply_to", format::addresses(reply_to)),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect();
        let from = summary.from.first();
        Self {
            raw_subject: summary.subject.clone(),
            sender: format::sender(&summary.from).to_owned(),
            sender_email: from.filter(|a| a.name.is_some()).map(|a| a.email.clone()),
            sender_key: from.map(|a| a.email.clone()).unwrap_or_default(),
            to_names: format::names(&summary.to),
            cc_names: format::names(&summary.cc),
            date: summary.date,
            addresses,
        }
    }

    pub fn subject(&self) -> Text {
        format::subject(self.raw_subject.as_deref())
    }

    /// Formats a short recipient summary such as `To Bob, Carol · Cc Dan`.
    pub fn recipients(&self) -> Text {
        let (to, cc) = (&self.to_names, &self.cc_names);
        match (to.is_empty(), cc.is_empty()) {
            (false, false) => Text::key("reader.to_and_cc").arg("to", to).arg("cc", cc),
            (false, true) => Text::key("reader.to_short").arg("names", to),
            (true, false) => Text::key("reader.cc_short").arg("names", cc),
            (true, true) => Text::default(),
        }
    }

    /// Returns full address headers and the formatted date for the Details popover,
    /// paired with their translation keys.
    pub fn details(&self, clock: &format::Clock) -> Vec<(&'static str, Text)> {
        let mut details: Vec<_> = (self.addresses.iter())
            .map(|(field, value)| (*field, value.into()))
            .collect();
        if let Some(date) = format::date(self.date, clock) {
            details.push(("field.date", date));
        }
        details
    }
}

/// Returns downloadable file attachments, excluding inline parts rendered in the body.
pub fn attachments(message: &Message) -> Vec<Attachment> {
    message
        .body
        .as_ref()
        .map(|body| body.files().cloned().collect())
        .unwrap_or_default()
}

/// Returns `(filename, button_label)` where `button_label` includes the file size if known.
pub fn attachment_label(attachment: &Attachment) -> (Text, Text) {
    let name = match &attachment.filename {
        Some(name) => name.into(),
        None => Text::key("reader.unnamed_attachment"),
    };
    let label = match attachment.size {
        Some(size) => Text::key("reader.attachment_label")
            .arg("name", &name)
            .arg("size", format::size(size.into())),
        None => name.clone(),
    };
    (name, label)
}

/// Returns the default directory for saving attachments (Downloads, or home as fallback).
pub fn download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.download_dir()
                .map(|d| d.to_path_buf())
                .or_else(|| Some(dirs.home_dir().to_path_buf()))
        })
        .unwrap_or_else(std::env::temp_dir)
}
