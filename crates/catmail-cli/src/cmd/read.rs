//! `catmail read` and `catmail attachment`: display messages and save attachments.

use std::io::{self, IsTerminal};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use catmail_core::{AttachmentId, MailClient, MessageId, safe_filename};
use clap::Args;

use crate::cmd::account_folders;
use crate::files;
use crate::json::{self, JsonRead};
use crate::output::{outln, print_message, printable, printable_text, user_labels, write_bytes};

#[derive(Args)]
pub(crate) struct Read {
    /// Message ID, as shown by `catmail ls`
    id: i64,
    /// Print the sanitized HTML body instead of plain text
    #[arg(long, conflicts_with = "raw")]
    html: bool,
    /// Print the raw RFC 5322 message source (`.eml`)
    #[arg(long)]
    raw: bool,
    /// Save non-inline attachments into this directory
    #[arg(long, value_name = "DIR")]
    save: Option<PathBuf>,
    /// Show only locally cached data without contacting the server
    #[arg(long, conflicts_with_all = ["raw", "save"])]
    offline: bool,
}

#[derive(Args)]
pub(crate) struct SaveAttachment {
    /// Attachment ID, as shown by `catmail read`
    id: i64,
    /// Output file path (must not exist) [default: stdout if not a terminal]
    #[arg(short, long)]
    output: Option<PathBuf>,
}

pub(crate) async fn read(client: &MailClient, args: Read, json: bool) -> Result<()> {
    let id = MessageId(args.id);
    if args.raw {
        let raw = client.raw_message(id).await?;
        return if io::stdout().is_terminal() {
            write_bytes(printable_text(&String::from_utf8_lossy(&raw)).as_bytes())
        } else {
            write_bytes(&raw)
        };
    }
    let message = if args.offline {
        client
            .get_message(id)
            .await?
            .with_context(|| format!("no message {id}"))?
    } else {
        client.download_message(id).await?
    };
    let mut saved = Vec::new();
    if let Some(dir) = &args.save {
        std::fs::create_dir_all(dir)?;
        // Save listed file attachments only; inline images belong to the HTML body.
        for a in message.body.iter().flat_map(|b| b.files()) {
            let data = client.attachment_content(a.id).await?;
            let name = safe_filename(a.filename.as_deref(), &format!("attachment-{}", a.id));
            let path = files::write_new(dir, &name, &data)
                .with_context(|| format!("failed to save into {}", dir.display()))?;
            saved.push(path);
        }
    }
    if json {
        return json::print(&JsonRead {
            message: (&message).into(),
            // Actual paths written (collision-disambiguated with ` (1)` etc.).
            saved: args.save.is_some().then_some(saved),
        });
    }
    let folders = account_folders(client, [message.summary.account_id]).await?;
    let labels = user_labels(&message.summary, &folders, None);
    print_message(&message, &labels, args.html)?;
    for path in saved {
        outln!("Saved {}", printable(&path.display().to_string()))?;
    }
    Ok(())
}

pub(crate) async fn save_attachment(client: &MailClient, args: SaveAttachment) -> Result<()> {
    let data = client.attachment_content(AttachmentId(args.id)).await?;
    match args.output {
        Some(path) => {
            if let Err(e) = files::write_new_file(&path, &data) {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    bail!(
                        "{} already exists; choose another name, or write to stdout",
                        path.display()
                    );
                }
                return Err(e).with_context(|| format!("failed to write {}", path.display()));
            }
        }
        None => {
            if io::stdout().is_terminal() {
                bail!("refusing to write an attachment to the terminal; use --output");
            }
            write_bytes(&data)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use catmail_core::ListQuery;
    use catmail_testkit::{FakeImap, ServerState};
    use serde_json::json;

    use super::*;
    use crate::test_support::{Printed, printed, printed_json, synced};

    /// A message from Mallory with a text file and a binary file attached.
    const NOTES: &str = "From: Mallory <m@example.com>\r\nTo: Alice <alice@example.com>\r\n\
        Subject: notes\r\nDate: Sat, 17 Oct 2026 10:00:00 +0800\r\n\
        Message-ID: <notes@example.com>\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee the notes.\r\n\
        --b\r\nContent-Type: text/plain; name=\"notes.txt\"\r\n\
        Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\nline one\r\n\
        --b\r\nContent-Type: application/octet-stream; name=\"data.bin\"\r\n\
        Content-Disposition: attachment; filename=\"data.bin\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b--\r\n";

    /// A server with [`NOTES`] in INBOX, synced, and the message's ID.
    async fn with_notes() -> (FakeImap, tempfile::TempDir, MailClient, i64) {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append(NOTES.as_bytes(), &[]);
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, &dir.path().join("data")).await;
        let inbox = client.find_folder(account, "INBOX").await.unwrap().unwrap();
        let listed = client.list_messages(inbox.id, ListQuery::new(10)).await;
        let id = listed.unwrap()[0].id.0;
        (fake, dir, client, id)
    }

    fn args(id: i64) -> Read {
        Read {
            id,
            html: false,
            raw: false,
            save: None,
            offline: false,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_is_printed_with_its_text_and_attachments() {
        let (fake, _dir, client, id) = with_notes().await;
        // Offline it is what the sync brought, and the server isn't asked for more.
        let commands = fake.state().log.len();
        let offline = Read {
            offline: true,
            ..args(id)
        };
        let text = printed(read(&client, offline, false)).await;
        assert!(
            text.starts_with("From:    Mallory <m@example.com>\n"),
            "{text}"
        );
        assert!(text.contains("\nSubject: notes\n"), "{text}");
        assert!(text.ends_with("\n\n(body not downloaded; run without --offline)\n"));
        let offline = Read {
            offline: true,
            ..args(id)
        };
        let read_offline = printed_json(read(&client, offline, true)).await;
        assert_eq!(read_offline["message"]["body"], json!(null));
        assert_eq!(fake.state().log.len(), commands);

        let text = printed(read(&client, args(id), false)).await;
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "From:    Mallory <m@example.com>");
        assert_eq!(lines[1], "To:      Alice <alice@example.com>");
        assert!(lines[2].starts_with("Date:    2026-10-1"), "{text}");
        assert_eq!(
            lines[3..],
            [
                "Subject: notes",
                "",
                "See the notes.",
                "",
                "ATTACHMENT  NAME       TYPE                      SIZE",
                "1           notes.txt  text/plain                8 B",
                "2           data.bin   application/octet-stream  3 B",
            ],
            "{text}"
        );
        // A message without HTML is its text with --html too.
        let html = Read {
            html: true,
            ..args(id)
        };
        assert_eq!(printed(read(&client, html, false)).await, text);

        let message = &printed_json(read(&client, args(id), true)).await["message"];
        assert_eq!(message["id"], id);
        assert_eq!(message["subject"], "notes");
        assert_eq!(message["message_id"], "notes@example.com");
        assert_eq!(message["to"][0]["email"], "alice@example.com");
        assert_eq!(
            message["body"]["text"].as_str().unwrap().trim(),
            "See the notes."
        );
        let names: Vec<_> = message["body"]["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["filename"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["notes.txt", "data.bin"]);

        let raw = Read {
            raw: true,
            ..args(id)
        };
        let source = printed(read(&client, raw, false)).await;
        // Byte for byte into a pipe; a terminal gets it with its line ends made printable.
        if !io::stdout().is_terminal() {
            assert_eq!(source, NOTES);
        }
        assert!(
            source.contains("Message-ID: <notes@example.com>"),
            "{source}"
        );

        // Reading leaves the message unread on the server.
        assert!(fake.state().inbox().messages[0].flags.is_empty());

        let missing = read(&client, args(id + 1), false).await.unwrap_err();
        assert!(missing.to_string().contains("not found"), "{missing}");
        let offline = Read {
            offline: true,
            ..args(id + 1)
        };
        let missing = read(&client, offline, false).await.unwrap_err();
        assert_eq!(missing.to_string(), format!("no message {}", id + 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn save_writes_the_attachments_beside_those_already_there() {
        let (_fake, dir, client, id) = with_notes().await;
        let into = dir.path().join("saved").join("here");
        let save = || Read {
            save: Some(into.clone()),
            ..args(id)
        };
        let text = printed(read(&client, save(), false)).await;
        let (notes, data) = (into.join("notes.txt"), into.join("data.bin"));
        assert!(
            text.ends_with(&format!(
                "Saved {}\nSaved {}\n",
                notes.display(),
                data.display()
            )),
            "{text}"
        );
        assert_eq!(std::fs::read(&data).unwrap(), [0, 1, 2]);
        assert_eq!(
            std::fs::read_to_string(&notes).unwrap().trim_end(),
            "line one"
        );

        // Again: nothing is written over, and --json names the files as they were written.
        let again = printed_json(read(&client, save(), true)).await;
        let (notes_1, data_1) = (into.join("notes (1).txt"), into.join("data (1).bin"));
        assert_eq!(again["saved"], json!([notes_1, data_1]));
        assert_eq!(std::fs::read(&data_1).unwrap(), [0, 1, 2]);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 4);
        // Without --save there is no such key.
        let plain = printed_json(read(&client, args(id), true)).await;
        assert_eq!(plain.get("saved"), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_attachment_goes_to_a_new_file_or_to_a_pipe() {
        let (_fake, dir, client, id) = with_notes().await;
        let message = printed_json(read(&client, args(id), true)).await;
        let data = message["message"]["body"]["attachments"][1]["id"]
            .as_i64()
            .unwrap();

        let path = dir.path().join("out.bin");
        let to_file = || SaveAttachment {
            id: data,
            output: Some(path.clone()),
        };
        assert_eq!(printed(save_attachment(&client, to_file())).await, "");
        assert_eq!(std::fs::read(&path).unwrap(), [0, 1, 2]);
        // A file that is there is left as it is.
        std::fs::write(&path, "mine").unwrap();
        let exists = save_attachment(&client, to_file()).await.unwrap_err();
        assert!(exists.to_string().contains("already exists"), "{exists}");
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");

        let to_stdout = SaveAttachment {
            id: data,
            output: None,
        };
        let written = Printed::default();
        let done = written.during(save_attachment(&client, to_stdout)).await;
        // The tests' stdout is a terminal only when they are run by hand without a runner
        // that captures it.
        if io::stdout().is_terminal() {
            assert!(done.unwrap_err().to_string().contains("--output"));
        } else {
            done.unwrap();
            assert_eq!(written.out(), "\0\x01\x02");
        }

        let unknown = SaveAttachment {
            id: data + 100,
            output: Some(dir.path().join("none.bin")),
        };
        assert!(save_attachment(&client, unknown).await.is_err());
        assert!(!dir.path().join("none.bin").exists());
    }
}
