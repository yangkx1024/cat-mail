//! What the reading pane says of a message apart from its body: the header in short and
//! in full, and the attachments offered as files.

use std::path::PathBuf;

use catmail_core::{Address, Attachment, Message, MessageSummary};

use crate::format;
use crate::i18n::Text;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Header {
    raw_subject: Option<String>,
    /// The sender's name, or address when there is no name.
    pub sender: String,
    /// The address, when the name took the first place.
    pub sender_email: Option<String>,
    /// What the avatar's color is picked by.
    pub sender_key: String,
    to_names: Text,
    cc_names: Text,
    /// When it was sent, if it says; shown on the user's clock, which can change while the
    /// message is open.
    pub date: Option<i64>,
    /// From, To, Cc and Reply-To in full, those that are present, each by its label's
    /// translation key.
    addresses: Vec<(&'static str, String)>,
}

impl Header {
    pub fn of(message: &Message) -> Self {
        Self::with_reply_to(&message.summary, &message.reply_to)
    }

    /// As the list has the message: all but Reply-To, which only the message itself has.
    /// For showing while the message loads.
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

    /// `To Bob, Carol · Cc Dan`, short names only, each field there is.
    pub fn recipients(&self) -> Text {
        let (to, cc) = (&self.to_names, &self.cc_names);
        match (to.is_empty(), cc.is_empty()) {
            (false, false) => Text::key("reader.to_and_cc").arg("to", to).arg("cc", cc),
            (false, true) => Text::key("reader.to_short").arg("names", to),
            (true, false) => Text::key("reader.cc_short").arg("names", cc),
            (true, true) => Text::default(),
        }
    }

    /// What "Details" lists: the addresses in full, then the date, if there is one; each
    /// by its label's translation key.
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

/// The attachments offered as files: not the inline parts, which the body shows.
pub fn attachments(message: &Message) -> Vec<Attachment> {
    message
        .body
        .as_ref()
        .map(|body| body.files().cloned().collect())
        .unwrap_or_default()
}

/// An attachment's name, and its button's label: the name and the size.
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

/// Where the save dialog starts: the user's downloads, or else their home.
pub fn download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.download_dir()
                .map(|d| d.to_path_buf())
                .or_else(|| Some(dirs.home_dir().to_path_buf()))
        })
        .unwrap_or_else(std::env::temp_dir)
}
