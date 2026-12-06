//! Terminal output for people: escaping text from strangers, aligned tables, and how
//! each command shows its results (`json.rs` is the same for scripts). How dates,
//! sizes and names read is `catmail_core::display`, shared with the GUI.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use catmail_core::{
    Account, Draft, DraftSummary, ErrorKind, Flags, Folder, FolderId, FolderKind, Identity,
    Message, MessageSummary, OpKind, OpStatus, OutboxEntry, OutboxStatus, PasswordOf, PendingOp,
    ServerConfig, SyncReport, display,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Like `println!`, but a closed stdout is no failure: see [`write_stdout`].
macro_rules! outln {
    () => {
        $crate::output::write_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::output::write_line(format_args!($($arg)*))
    };
}
pub(crate) use outln;

/// Like `eprintln!`, but a closed stderr loses the line rather than panicking: no one
/// reads it, as after `2>&1 | head`.
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::output::write_error_line(format_args!($($arg)*))
    };
}
pub(crate) use errln;

/// Whether stdout was found closed: whoever read it stopped, as `| head` does once it
/// has its lines.
static STDOUT_CLOSED: AtomicBool = AtomicBool::new(false);

pub(crate) fn stdout_closed() -> bool {
    STDOUT_CLOSED.load(Ordering::Relaxed)
}

/// [`outln!`]'s line.
pub(crate) fn write_line(line: fmt::Arguments<'_>) -> Result<()> {
    // The test harness captures only what `print!` and its kin print.
    #[cfg(test)]
    {
        println!("{line}");
        Ok(())
    }
    #[cfg(not(test))]
    write_stdout(|stdout| writeln!(stdout, "{line}"))
}

/// Writes `bytes` to stdout as they are, such as a whole message or an attachment.
pub(crate) fn write_bytes(bytes: &[u8]) -> Result<()> {
    write_stdout(|stdout| {
        stdout.write_all(bytes)?;
        stdout.flush()
    })
}

/// Writes to stdout with `write`, unless it was found closed. A closed stdout is no
/// failure: the command goes on with its work (a message it sends is sent, the draft's
/// copy on the server goes), what it prints is lost, and it exits as `exit::code`
/// says. Any other error writing is a failure.
fn write_stdout(write: impl FnOnce(&mut io::StdoutLock<'static>) -> io::Result<()>) -> Result<()> {
    if stdout_closed() {
        return Ok(());
    }
    closed_is_no_failure(write(&mut io::stdout().lock()), &STDOUT_CLOSED)
}

/// What writing stdout with `written` means for the command; `closed` notes a broken
/// pipe.
fn closed_is_no_failure(written: io::Result<()>, closed: &AtomicBool) -> Result<()> {
    match written {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
            closed.store(true, Ordering::Relaxed);
            Ok(())
        }
        written => written.context("failed to write to stdout"),
    }
}

/// [`errln!`]'s line.
pub(crate) fn write_error_line(line: fmt::Arguments<'_>) {
    write_error(format_args!("{line}\n"));
}

/// Asks on stderr, for the answer to follow on the same line.
pub(crate) fn prompt(question: &str) {
    write_error(format_args!("{question}"));
}

fn write_error(text: fmt::Arguments<'_>) {
    #[cfg(test)]
    eprint!("{text}");
    // Nowhere to tell of it.
    #[cfg(not(test))]
    {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_fmt(text).and_then(|()| stderr.flush());
    }
}

/// Whose login an error was about, as far as the command can tell.
#[derive(Clone, Copy)]
pub(crate) enum Login<'a> {
    /// Some account's or sending address's.
    Unknown,
    /// The account's own: reading its mail, or sending as its own address.
    Account(&'a Account),
    /// Sending as this address of the account.
    Sending(&'a Account, &'a Identity),
}

/// Under an error of `kind` about that login, the command that gets it working, when
/// only the user giving it again does: signing in to the provider again, or the password
/// (the server turned it down, or the keyring has none, as after restoring a backup on
/// another computer). None for a provider's sign-in the server turned down: that isn't
/// the sign-in's to fix. None either for a password whose owner the command doesn't
/// know: the error may be about one just typed.
pub(crate) fn login_hint(kind: ErrorKind, login: Login<'_>) -> Option<String> {
    let password = |of: PasswordOf| match of {
        PasswordOf::Account(id) => format!("`catmail account password {id}`"),
        PasswordOf::Identity(_, id) => format!("`catmail identity password {id}`"),
    };
    match (kind, login) {
        (ErrorKind::Reauthorize, login) => {
            let account = match login {
                Login::Unknown => "<account>".to_owned(),
                Login::Account(account) | Login::Sending(account, _) => account.id.to_string(),
            };
            Some(format!(
                "`catmail account reauth {account}` signs in to it again"
            ))
        }
        (ErrorKind::Auth, Login::Account(account)) => {
            let of = PasswordOf::of_account(account)?;
            Some(format!("{} takes its password again", password(of)))
        }
        (ErrorKind::Auth, Login::Sending(account, identity)) => {
            let of = PasswordOf::sending(account, identity)?;
            Some(format!("{} takes its password again", password(of)))
        }
        _ => None,
    }
}

/// Under [`Error::NoPassword`](catmail_core::Error::NoPassword) from a command that
/// doesn't know whose it is: both commands that take one again.
pub(crate) const NO_PASSWORD_HINT: &str = "`catmail account password <account>` takes it again \
     (`catmail identity password <id>` for a sending address with a login of its own)";

/// Shortens to at most `width` terminal columns, marking the cut with `…`.
pub(crate) fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// Escapes characters that a terminal would act on rather than show: C0/C1 controls
/// (ESC sequences, line breaks) and bidi overrides that reorder the rest of the line.
/// Subjects, names and server messages come from strangers.
pub(crate) fn printable(s: &str) -> Cow<'_, str> {
    if !s.chars().any(is_unsafe) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        if is_unsafe(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Left-aligned columns, padded by display width so CJK text lines up. Cells are
/// escaped with [`printable`] before measuring.
pub(crate) fn print_table(header: &[&str], rows: Vec<Vec<String>>) -> Result<()> {
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| match printable(&cell) {
                    Cow::Owned(escaped) => escaped,
                    Cow::Borrowed(_) => cell,
                })
                .collect()
        })
        .collect();
    let header: Vec<String> = header.iter().map(|h| h.to_string()).collect();
    let widths: Vec<usize> = (0..header.len())
        .map(|i| {
            rows.iter()
                .chain([&header])
                .map(|r| r[i].width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for row in [&header].into_iter().chain(&rows) {
        let line: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(cell, w)| format!("{cell}{}", " ".repeat(w - cell.width())))
            .collect();
        outln!("{}", line.join("  ").trim_end())?;
    }
    Ok(())
}

/// C0/C1 controls and bidi overrides: what a terminal would act on or reorder rather
/// than show.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Like [`printable`], for multi-line text such as a message body: line breaks and
/// tabs are kept (CRLF becomes LF), everything else unsafe is escaped.
pub(crate) fn printable_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\t' => out.push(c),
            c if is_unsafe(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// Each with its identities: SMTP is its default's.
pub(crate) fn print_accounts(accounts: &[(Account, Vec<Identity>)]) -> Result<()> {
    if accounts.is_empty() {
        outln!("No accounts. Add one with `catmail account add`.")?;
        return Ok(());
    }
    let rows = accounts
        .iter()
        .map(|(a, identities)| {
            let smtp = identities.iter().find(|i| i.is_default);
            vec![
                a.id.to_string(),
                a.email.clone(),
                a.auth.as_str().to_owned(),
                server(&a.imap),
                smtp.map(|i| server(&i.smtp)).unwrap_or_default(),
            ]
        })
        .collect();
    print_table(&["ID", "EMAIL", "AUTH", "IMAP", "SMTP"], rows)
}

fn server(s: &ServerConfig) -> String {
    format!("{}:{} ({})", s.host, s.port, s.security)
}

/// The account's identities. SAVES SENT: whether the server saves what goes out to Sent
/// itself, "(auto)" when guessed.
pub(crate) fn print_identities(account: &Account, identities: &[Identity]) -> Result<()> {
    if identities.is_empty() {
        outln!("No identities. Add one with `catmail identity add`.")?;
        return Ok(());
    }
    let rows = identities
        .iter()
        .map(|i| {
            let default = if i.is_default { "*" } else { "" };
            let saves = if i.server_saves_sent(account) {
                "yes"
            } else {
                "no"
            };
            let saves_sent = match i.saves_sent {
                Some(_) => saves.to_owned(),
                None => format!("{saves} (auto)"),
            };
            vec![
                i.id.to_string(),
                i.email.clone(),
                server(&i.smtp),
                default.into(),
                saves_sent,
            ]
        })
        .collect();
    print_table(&["ID", "EMAIL", "SMTP", "DEFAULT", "SAVES SENT"], rows)
}

pub(crate) fn print_sync_report(report: &SyncReport) -> Result<()> {
    let mut quiet = true;
    for folder in &report.folders {
        let mut parts = Vec::new();
        if folder.uidvalidity_changed {
            parts.push("UIDVALIDITY changed, refetched".to_owned());
        }
        for (n, what) in [
            (folder.ops_applied, "local changes made"),
            (
                folder.ops_failed,
                "local changes refused and undone (see `catmail ops`)",
            ),
            (folder.added, "new"),
            (folder.sorted, "sorted by rules"),
            (folder.updated, "updated"),
            (folder.removed, "removed"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        if let Some(error) = &folder.error {
            parts.push(format!("failed: {error}"));
        }
        if !parts.is_empty() {
            quiet = false;
            outln!(
                "  {}: {}",
                printable(&folder.name),
                printable(&parts.join(", "))
            )?;
        }
    }
    if report.drafts_failed > 0 {
        quiet = false;
        outln!(
            "  {} draft(s) refused by the server's Drafts folder (see `catmail draft show`)",
            report.drafts_failed
        )?;
    }
    if quiet {
        outln!("  up to date ({} folders)", report.folders.len())?;
    }
    Ok(())
}

/// Why a Gmail account's labels are synced as folders, and how to have labels again.
pub(crate) const ALL_MAIL_HIDDEN: &str = "Gmail's All Mail is hidden from IMAP, so its labels \
    are synced as folders. Turn on \"Show in IMAP\" for All Mail in Gmail's settings.";

/// An account's folders. Gmail's labels hidden from IMAP in its settings are left out,
/// as the GUI leaves them out; a KIND column tells labels from folders, on an account
/// that has them.
pub(crate) fn print_folders(folders: &[Folder]) -> Result<()> {
    let (header, rows) = folder_table(folders);
    print_table(&header, rows)
}

fn folder_table(folders: &[Folder]) -> (Vec<&'static str>, Vec<Vec<String>>) {
    let kinds = folders.iter().any(|f| f.kind == FolderKind::Label);
    let rows = folders
        .iter()
        .filter(|f| f.listed)
        .map(|f| {
            let [unread, total] = if f.selectable {
                [f.unread_count.to_string(), f.total_count.to_string()]
            } else {
                ["-".into(), "-".into()]
            };
            let mut row = vec![f.name.clone()];
            if kinds {
                // In words people use; `--json` has the engine's (`location`).
                let kind = match f.kind {
                    FolderKind::Label => "label",
                    FolderKind::Location => "folder",
                };
                row.push(kind.into());
            }
            row.push(f.role.map(|r| r.as_str().to_owned()).unwrap_or_default());
            row.extend([unread, total]);
            row
        })
        .collect();
    let mut header = vec!["FOLDER"];
    if kinds {
        header.push("KIND");
    }
    header.extend(["ROLE", "UNREAD", "TOTAL"]);
    (header, rows)
}

/// The names of the message's user labels ([`Folder::is_user_label`]) but `except`,
/// sorted; `folders` are its account's.
pub(crate) fn user_labels(
    message: &MessageSummary,
    folders: &HashMap<FolderId, Folder>,
    except: Option<FolderId>,
) -> Vec<String> {
    let mut names: Vec<String> = message
        .labels
        .iter()
        .filter(|&&id| Some(id) != except)
        .filter_map(|id| folders.get(id))
        .filter(|f| f.is_user_label())
        .map(|f| f.name.clone())
        .collect();
    names.sort();
    names
}

/// `folders` are the messages' accounts'. The messages of one folder, `listed_in`, or
/// from anywhere (search results), which adds a FOLDER column. A LABELS column, when any
/// has a user label, leaves out `listed_in`: every message has it.
pub(crate) fn print_message_table(
    messages: &[MessageSummary],
    folders: &HashMap<FolderId, Folder>,
    listed_in: Option<FolderId>,
) -> Result<()> {
    let (header, rows) = message_table(messages, folders, listed_in);
    print_table(&header, rows)
}

fn message_table(
    messages: &[MessageSummary],
    folders: &HashMap<FolderId, Folder>,
    listed_in: Option<FolderId>,
) -> (Vec<&'static str>, Vec<Vec<String>>) {
    let labels: Vec<Vec<String>> = messages
        .iter()
        .map(|m| user_labels(m, folders, listed_in))
        .collect();
    let with_labels = labels.iter().any(|l| !l.is_empty());
    let rows = messages
        .iter()
        .zip(labels)
        .map(|(m, labels)| {
            let mut marks = String::new();
            marks.push(if m.flags.contains(Flags::SEEN) {
                ' '
            } else {
                '*'
            });
            marks.push(if m.flags.contains(Flags::FLAGGED) {
                '!'
            } else {
                ' '
            });
            marks.push(if m.has_attachments { '@' } else { ' ' });
            let mut row = vec![m.id.to_string(), marks, display::date(m.date)];
            if listed_in.is_none() {
                let name = folders.get(&m.folder_id).map(|f| f.name.as_str());
                row.push(truncate(name.unwrap_or_default(), 16));
            }
            row.push(truncate(display::sender(&m.from), 24));
            if with_labels {
                row.push(truncate(&labels.join(", "), 20));
            }
            row.push(display::subject(m.subject.as_deref()).to_owned());
            row
        })
        .collect();
    let mut header = vec!["ID", "", "DATE"];
    if listed_in.is_none() {
        header.push("FOLDER");
    }
    header.push("FROM");
    if with_labels {
        header.push("LABELS");
    }
    header.push("SUBJECT");
    (header, rows)
}

fn header(name: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    outln!("{name:<9}{}", printable(value))
}

/// `labels` are the names of its user labels.
pub(crate) fn print_message(message: &Message, labels: &[String], html: bool) -> Result<()> {
    let m = &message.summary;
    header("From:", &display::addresses(&m.from))?;
    header("To:", &display::addresses(&m.to))?;
    header("Cc:", &display::addresses(&m.cc))?;
    header("Date:", &display::date(m.date))?;
    header("Subject:", display::subject(m.subject.as_deref()))?;
    header("Labels:", &labels.join(", "))?;
    outln!()?;
    let Some(body) = &message.body else {
        outln!("(body not downloaded; run without --offline)")?;
        return Ok(());
    };
    let text = if html {
        body.html.as_deref().or(body.text.as_deref())
    } else {
        body.text.as_deref()
    };
    match text {
        Some(text) => outln!("{}", printable_text(text.trim_end()))?,
        None => outln!("(no text)")?,
    }
    let attachments: Vec<_> = body.files().collect();
    if !attachments.is_empty() {
        outln!()?;
        let rows = attachments
            .iter()
            .map(|a| {
                vec![
                    a.id.to_string(),
                    a.filename.clone().unwrap_or_else(|| "(unnamed)".into()),
                    a.mime_type.clone(),
                    match a.size {
                        Some(size) if a.downloaded => display::size(size.into()),
                        Some(size) => format!("~{}", display::size(size.into())),
                        None => String::new(),
                    },
                ]
            })
            .collect();
        print_table(&["ATTACHMENT", "NAME", "TYPE", "SIZE"], rows)?;
    }
    Ok(())
}

/// `folders` are those the changes are in or move to.
pub(crate) fn print_ops(ops: &[PendingOp], folders: &HashMap<FolderId, Folder>) -> Result<()> {
    if ops.is_empty() {
        outln!("No changes waiting for the server.")?;
        return Ok(());
    }
    let name = |id: FolderId| {
        folders
            .get(&id)
            .map_or_else(|| id.to_string(), |f| f.name.clone())
    };
    let rows = ops
        .iter()
        .map(|op| {
            vec![
                op.id.to_string(),
                op.status.to_string(),
                change(op.kind, &name),
                name(op.folder_id),
                truncate(op.subject.as_deref().unwrap_or_default(), 30),
                match op.status {
                    OpStatus::Conflict => "folder was rebuilt on the server".into(),
                    _ => op.last_error.clone().unwrap_or_default(),
                },
            ]
        })
        .collect();
    print_table(
        &["ID", "STATUS", "CHANGE", "FOLDER", "SUBJECT", "LAST ERROR"],
        rows,
    )
}

fn change(kind: OpKind, folder: &impl Fn(FolderId) -> String) -> String {
    match kind {
        OpKind::Flags { add, remove } => {
            let names = [
                (Flags::SEEN, "read"),
                (Flags::FLAGGED, "flagged"),
                (Flags::ANSWERED, "answered"),
            ];
            let mut parts = Vec::new();
            for (flag, name) in names {
                if add.contains(flag) {
                    parts.push(format!("+{name}"));
                }
                if remove.contains(flag) {
                    parts.push(format!("-{name}"));
                }
            }
            parts.join(" ")
        }
        OpKind::Move { to } => format!("move to {}", folder(to)),
        OpKind::Delete => "delete".into(),
        OpKind::Label { label, add } => {
            format!("{}label {}", if add { "+" } else { "-" }, folder(label))
        }
    }
}

pub(crate) fn print_drafts(drafts: &[DraftSummary]) -> Result<()> {
    if drafts.is_empty() {
        outln!("No drafts.")?;
        return Ok(());
    }
    let rows = drafts
        .iter()
        .map(|d| {
            vec![
                d.id.to_string(),
                display::date(Some(d.updated_at)),
                server_status(d.on_server, d.upload_error.as_ref()).into(),
                truncate(&display::names(d.recipients()), 30),
                if d.attachments.is_empty() { "" } else { "@" }.into(),
                display::subject(Some(&d.subject)).to_owned(),
            ]
        })
        .collect();
    print_table(&["ID", "CHANGED", "SERVER", "TO", "", "SUBJECT"], rows)
}

/// `from` is the identity it is sent as.
pub(crate) fn print_draft(draft: &Draft, from: Option<&Identity>) -> Result<()> {
    let c = &draft.content;
    if let Some(from) = from {
        header("From:", &from.email)?;
    }
    header("To:", &display::addresses(&c.to))?;
    header("Cc:", &display::addresses(&c.cc))?;
    header("Bcc:", &display::addresses(&c.bcc))?;
    header("Subject:", display::subject(Some(&c.subject)))?;
    if let Some(outbox) = draft.outbox {
        header("Status:", &format!("being sent (outbox entry {outbox})"))?;
    }
    match &draft.upload_error {
        Some(error) => header("Server:", &format!("refused to store it: {error}"))?,
        None if !draft.on_server => header("Server:", "not in the Drafts folder yet")?,
        None => {}
    }
    outln!()?;
    outln!("{}", printable_text(c.text_as_sent().trim_end()))?;
    if !draft.attachments.is_empty() {
        outln!()?;
        let rows = draft
            .attachments
            .iter()
            .map(|a| {
                vec![
                    a.id.to_string(),
                    a.filename.clone(),
                    a.mime_type.clone(),
                    display::size(a.size),
                ]
            })
            .collect();
        print_table(&["ATTACHMENT", "NAME", "TYPE", "SIZE"], rows)?;
    }
    Ok(())
}

/// Whether the server has the draft's copy: `on_server`, or refused it with
/// `upload_error`.
fn server_status(on_server: bool, upload_error: Option<&String>) -> &'static str {
    match (on_server, upload_error) {
        (true, _) => "saved",
        (false, Some(_)) => "refused",
        (false, None) => "",
    }
}

pub(crate) fn print_outbox(entries: &[OutboxEntry]) -> Result<()> {
    if entries.is_empty() {
        outln!("The outbox is empty.")?;
        return Ok(());
    }
    let rows = entries
        .iter()
        .map(|e| {
            let state = match (e.status, e.next_attempt_at) {
                (OutboxStatus::Queued | OutboxStatus::Accepted, Some(at)) if e.attempts > 0 => {
                    format!("{}, next try {}", e.status, display::date(Some(at)))
                }
                (status, _) => status.to_string(),
            };
            vec![
                e.id.to_string(),
                state,
                truncate(&e.recipients.join(", "), 30),
                truncate(display::subject(Some(&e.subject)), 30),
                e.last_error.clone().unwrap_or_default(),
            ]
        })
        .collect();
    print_table(&["ID", "STATUS", "TO", "SUBJECT", "LAST ERROR"], rows)
}

#[cfg(test)]
mod tests {
    use catmail_core::{AccountId, FolderRole, MessageId};

    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_login_error_names_the_command_that_takes_the_login_again() {
        use catmail_core::{AccountAuth, OAuthProvider, Security};
        use catmail_testkit::{FakeImap, ServerState};

        use crate::test_support::{add_news_identity, synced};

        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, id) = synced(&fake, dir.path()).await;
        let account = client.get_account(id).await.unwrap().unwrap();
        let own = client.list_identities(id).await.unwrap().remove(0);
        let smtp = ServerConfig {
            host: "smtp.example.org".into(),
            port: 465,
            security: Security::Tls,
        };
        let news = add_news_identity(&client, id, smtp).await;
        let hint = |kind, login| login_hint(kind, login).unwrap_or_default();

        // A password the server turned down, or one the keyring doesn't have: its
        // owner's command, which for the account's own address is the account's.
        let password = format!("`catmail account password {id}` takes its password again");
        assert_eq!(hint(ErrorKind::Auth, Login::Account(&account)), password);
        assert_eq!(
            hint(ErrorKind::Auth, Login::Sending(&account, &own)),
            password
        );
        assert_eq!(
            hint(ErrorKind::Auth, Login::Sending(&account, &news)),
            format!(
                "`catmail identity password {}` takes its password again",
                news.id
            )
        );
        // Not knowing whose: none, the error may be about one just typed.
        assert_eq!(login_hint(ErrorKind::Auth, Login::Unknown), None);

        // A provider's sign-in has no password to take, and is signed in to again when
        // the provider says so.
        let oauth = Account {
            auth: AccountAuth::OAuth(OAuthProvider::Google),
            ..account.clone()
        };
        assert_eq!(login_hint(ErrorKind::Auth, Login::Account(&oauth)), None);
        assert_eq!(
            login_hint(ErrorKind::Auth, Login::Sending(&oauth, &own)),
            None
        );
        let reauth = format!("`catmail account reauth {id}` signs in to it again");
        assert_eq!(hint(ErrorKind::Reauthorize, Login::Account(&oauth)), reauth);
        assert_eq!(
            hint(ErrorKind::Reauthorize, Login::Sending(&oauth, &own)),
            reauth
        );
        assert!(hint(ErrorKind::Reauthorize, Login::Unknown).contains("reauth <account>"));
        // Nothing the user's login fixes.
        assert_eq!(
            login_hint(ErrorKind::Network, Login::Account(&account)),
            None
        );
    }

    #[test]
    fn only_a_broken_pipe_is_no_failure() {
        let closed = AtomicBool::new(false);
        closed_is_no_failure(Err(io::Error::other("disk full")), &closed).unwrap_err();
        assert!(!closed.load(Ordering::Relaxed));
        closed_is_no_failure(Err(io::ErrorKind::BrokenPipe.into()), &closed).unwrap();
        assert!(closed.load(Ordering::Relaxed));
    }

    #[test]
    fn printable_escapes_terminal_controls() {
        // =?UTF-8?B?G1sySnNwb29m?= decodes to ESC [2J followed by "spoof".
        assert_eq!(printable("\u{1b}[2Jspoof"), "\\u{1b}[2Jspoof");
        assert_eq!(printable("a\nb\tc\u{9b}"), "a\\u{a}b\\u{9}c\\u{9b}");
        assert_eq!(printable("evil\u{202e}fdp.exe"), "evil\\u{202e}fdp.exe");
        assert!(matches!(
            printable("你好，世界 ok"),
            Cow::Borrowed("你好，世界 ok")
        ));
    }

    fn folder(id: i64, name: &str, role: Option<FolderRole>, kind: FolderKind) -> Folder {
        Folder {
            id: FolderId(id),
            account_id: AccountId(1),
            name: name.into(),
            delimiter: Some('/'),
            role,
            kind,
            listed: true,
            selectable: true,
            inferiors: true,
            unread_count: 0,
            total_count: 0,
            last_synced_at: None,
        }
    }

    /// INBOX (1) and Important (2) are system labels, Work (3) and Personal (4) the user's,
    /// Hidden (5) hidden from IMAP; All Mail (6) is where messages are.
    fn gmail() -> Vec<Folder> {
        let label = FolderKind::Label;
        let mut hidden = folder(5, "Hidden", None, label);
        hidden.listed = false;
        vec![
            folder(1, "INBOX", Some(FolderRole::Inbox), label),
            folder(2, "[Gmail]/Important", Some(FolderRole::Important), label),
            folder(3, "Work", None, label),
            folder(4, "Personal", None, label),
            hidden,
            folder(
                6,
                "[Gmail]/All Mail",
                Some(FolderRole::All),
                FolderKind::Location,
            ),
        ]
    }

    fn message(id: i64, labels: &[i64]) -> MessageSummary {
        MessageSummary {
            id: MessageId(id),
            account_id: AccountId(1),
            folder_id: FolderId(6),
            subject: Some(format!("m{id}")),
            from: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            date: None,
            snippet: None,
            flags: Flags::SEEN,
            has_attachments: false,
            labels: labels.iter().map(|&id| FolderId(id)).collect(),
        }
    }

    #[test]
    fn folders_tell_labels_apart_and_leave_hidden_ones_out() {
        let (header, rows) = folder_table(&gmail());
        assert_eq!(header, ["FOLDER", "KIND", "ROLE", "UNREAD", "TOTAL"]);
        let kinds: Vec<_> = rows
            .iter()
            .map(|r| (r[0].as_str(), r[1].as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("INBOX", "label"),
                ("[Gmail]/Important", "label"),
                ("Work", "label"),
                ("Personal", "label"),
                ("[Gmail]/All Mail", "folder"),
            ]
        );
        // Without labels, no column for them.
        let standard = [folder(
            1,
            "INBOX",
            Some(FolderRole::Inbox),
            FolderKind::Location,
        )];
        assert_eq!(
            folder_table(&standard).0,
            ["FOLDER", "ROLE", "UNREAD", "TOTAL"]
        );
    }

    #[test]
    fn messages_show_their_user_labels() {
        let folders: HashMap<_, _> = gmail().into_iter().map(|f| (f.id, f)).collect();
        let messages = [message(1, &[1, 2, 3, 4, 5]), message(2, &[3])];
        // In Work: the other user labels; not INBOX, Important or the hidden one.
        let (header, rows) = message_table(&messages, &folders, Some(FolderId(3)));
        assert_eq!(header, ["ID", "", "DATE", "FROM", "LABELS", "SUBJECT"]);
        assert_eq!(rows[0][4], "Personal");
        assert_eq!(rows[1][4], "");
        // Search results: every user label, and the folder.
        let (header, rows) = message_table(&messages, &folders, None);
        assert_eq!(
            header,
            ["ID", "", "DATE", "FOLDER", "FROM", "LABELS", "SUBJECT"]
        );
        assert_eq!(rows[0][3], "[Gmail]/All Mail");
        assert_eq!(rows[0][5], "Personal, Work");
        // No user labels, no column.
        let (header, _) = message_table(&[message(3, &[1])], &folders, Some(FolderId(1)));
        assert_eq!(header, ["ID", "", "DATE", "FROM", "SUBJECT"]);
    }

    #[test]
    fn truncate_counts_display_width() {
        assert_eq!(truncate("张三丰", 5), "张三…");
        assert_eq!(truncate("abc", 5), "abc");
    }

    #[test]
    fn printable_text_keeps_lines() {
        assert_eq!(
            printable_text("a\r\nb\tc\n\u{1b}[31m"),
            "a\nb\tc\n\\u{1b}[31m"
        );
        assert_eq!(printable_text("x\ry"), "x\\u{d}y");
    }
}
