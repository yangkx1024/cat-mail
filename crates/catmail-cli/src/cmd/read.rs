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
