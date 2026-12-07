//! Message composition: `compose`, `reply`, `forward`, and `draft` (sending lives in
//! `outbox.rs`).
//!
//! Draft changes are pushed to the server's Drafts folder immediately; if the server is
//! unreachable, the draft is still persisted locally for the next `catmail sync` or
//! `catmail ops flush`.

use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use catmail_core::{
    AccountId, Address, Draft, DraftAttachmentId, DraftBody, DraftChanges, DraftContent, DraftId,
    Forwarding, IdentityId, MailClient, MessageId, NewFile, display, parse_addresses,
};
use clap::{Args, Subcommand};

use crate::cmd::ops::save_to_server;
use crate::cmd::{identity, one_account, outbox, summary};
use crate::json::{self, JsonDraft, JsonDraftAttachment};
use crate::output::{errln, outln, print_draft, print_drafts, printable};

fn print_draft_json(draft: &Draft) -> Result<()> {
    json::print_keyed("draft", &JsonDraft::from(&draft.into()))
}

#[derive(Args)]
pub(crate) struct Compose {
    /// Account ID or email address to send from [default: the only account]
    #[arg(short, long)]
    account: Option<String>,
    #[command(flatten)]
    fields: Fields,
    /// Attach a file (repeatable); contents are copied immediately
    #[arg(long, value_name = "FILE")]
    attach: Vec<PathBuf>,
    /// Send immediately instead of saving as a draft
    #[arg(long)]
    send: bool,
}

/// Shared fields for `compose` and `draft edit` (only provided fields change on edit).
#[derive(Args)]
pub(crate) struct Fields {
    #[command(flatten)]
    from: SendAs,
    #[command(flatten)]
    recipients: Recipients,
    #[arg(short, long)]
    subject: Option<String>,
    /// Message body text
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    /// Read message body text from a file, or stdin with `-`
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct SendAs {
    /// Identity to send as, by address or ID [default: account's default identity]. In
    /// `draft edit`, may name another account's identity to move the draft there (except
    /// for replies)
    #[arg(long, value_name = "IDENTITY")]
    from: Option<String>,
}

impl SendAs {
    async fn resolve(&self, client: &MailClient, account: AccountId) -> Result<Option<IdentityId>> {
        let Some(from) = &self.from else {
            return Ok(None);
        };
        Ok(Some(identity::resolve_from(client, account, from).await?))
    }

    /// Resolves `self.from` among the identities permitted for `draft`, if specified.
    async fn resolve_for(&self, client: &MailClient, draft: &Draft) -> Result<Option<IdentityId>> {
        let Some(from) = &self.from else {
            return Ok(None);
        };
        Ok(Some(
            identity::resolve_draft_from(client, draft, from).await?,
        ))
    }
}

#[derive(Args)]
pub(crate) struct Recipients {
    /// Recipients, comma- or semicolon-separated (e.g. `a@example.com, 张三 <zhang@example.com>`)
    #[arg(long)]
    to: Option<String>,
    #[arg(long)]
    cc: Option<String>,
    /// Blind carbon-copy recipients (hidden from other recipients)
    #[arg(long)]
    bcc: Option<String>,
}

#[derive(Args)]
pub(crate) struct Reply {
    /// Message ID, as shown by `catmail ls`
    id: i64,
    /// [default: the address the message was sent to]
    #[command(flatten)]
    from: SendAs,
    /// Reply to all recipients instead of only the sender
    #[arg(long)]
    all: bool,
    /// Reply text placed above the quoted message
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    /// Read reply text from a file, or stdin with `-`
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
    /// Attach a file (repeatable)
    #[arg(long, value_name = "FILE")]
    attach: Vec<PathBuf>,
    /// Send immediately instead of saving as a draft
    #[arg(long)]
    send: bool,
}

#[derive(Args)]
pub(crate) struct Forward {
    /// Message ID, as shown by `catmail ls`
    id: i64,
    #[command(flatten)]
    from: SendAs,
    #[command(flatten)]
    recipients: Recipients,
    /// Introductory text placed above the forwarded message
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    /// Read introductory text from a file, or stdin with `-`
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
    /// Attach an additional file (repeatable), alongside the original attachments
    #[arg(long, value_name = "FILE")]
    attach: Vec<PathBuf>,
    /// Attach the original message whole as a `.eml` file with all headers instead of
    /// quoting it and copying its attachments
    #[arg(long)]
    as_attachment: bool,
    /// Send immediately instead of saving as a draft
    #[arg(long)]
    send: bool,
}

#[derive(Subcommand)]
pub(crate) enum DraftCommand {
    /// List drafts (messages currently sending appear in `catmail outbox`)
    List {
        /// Account ID or email address [default: the only account]
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Show a draft
    Show { id: i64 },
    /// Edit a draft; only specified options are updated
    Edit {
        id: i64,
        #[command(flatten)]
        fields: Fields,
        /// Remove the quoted reply or forwarded message (`--body` alone keeps it)
        #[arg(long)]
        no_quote: bool,
    },
    /// Attach files to a draft
    Attach {
        id: i64,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Remove an attachment, by the ID shown in `catmail draft show`
    Detach { attachment: i64 },
    /// Delete a draft
    Rm { id: i64 },
}

const NO_RECIPIENT: &str = "--send needs a recipient: --to, --cc or --bcc";

pub(crate) async fn compose(client: &MailClient, args: Compose, json: bool) -> Result<()> {
    let account = one_account(client, args.account.as_deref()).await?;
    let identity = args.fields.from.resolve(client, account.id).await?;
    let mut content = DraftContent::default();
    args.fields.changes()?.apply(&mut content);
    // Validate recipients before creating a draft so invalid input leaves nothing behind.
    if args.send && content.recipients().next().is_none() {
        bail!(NO_RECIPIENT);
    }
    let draft = client
        .create_draft(account.id, identity, content, files(args.attach))
        .await?;
    finish_draft(client, draft, args.send, json).await
}

pub(crate) async fn reply(client: &MailClient, args: Reply, json: bool) -> Result<()> {
    // Read body before creating the draft so a missing file leaves nothing behind.
    let text = read_body(args.body, args.body_file.as_ref())?;
    let from = from_for(client, &args.from, MessageId(args.id)).await?;
    let draft = client
        .reply(
            MessageId(args.id),
            args.all,
            from,
            text.unwrap_or_default(),
            files(args.attach),
        )
        .await?;
    finish_draft(client, draft, args.send, json).await
}

pub(crate) async fn forward(client: &MailClient, args: Forward, json: bool) -> Result<()> {
    // Validate body and recipients before creating the draft so errors leave nothing behind.
    let text = read_body(args.body, args.body_file.as_ref())?;
    let [to, cc, bcc] = args.recipients.parse()?.map(Option::unwrap_or_default);
    let forwarding = Forwarding {
        to,
        cc,
        bcc,
        text: text.unwrap_or_default(),
        as_attachment: args.as_attachment,
    };
    if args.send && forwarding.recipients().next().is_none() {
        bail!(NO_RECIPIENT);
    }
    let from = from_for(client, &args.from, MessageId(args.id)).await?;
    let draft = client
        .forward(MessageId(args.id), from, forwarding, files(args.attach))
        .await?;
    finish_draft(client, draft, args.send, json).await
}

/// Resolves `from` against the account of `message` so the draft starts with the right
/// identity.
async fn from_for(
    client: &MailClient,
    from: &SendAs,
    message: MessageId,
) -> Result<Option<IdentityId>> {
    if from.from.is_none() {
        return Ok(None);
    }
    let account = summary(client, message).await?.account_id;
    from.resolve(client, account).await
}

fn files(paths: Vec<PathBuf>) -> Vec<NewFile> {
    paths.into_iter().map(NewFile::Path).collect()
}

/// Sends the new draft if `send_now` is set, otherwise uploads it to Drafts and prints
/// its ID. Attachments are read during draft creation so an unreadable file fails before
/// any draft is persisted.
async fn finish_draft(
    client: &MailClient,
    mut draft: Draft,
    send_now: bool,
    json: bool,
) -> Result<()> {
    if send_now {
        return outbox::send(client, draft.id, json).await;
    }
    save_to_server(client, draft.account_id).await;
    draft = client
        .get_draft(draft.id)
        .await?
        .context("draft vanished")?;
    if json {
        print_draft_json(&draft)?;
    } else {
        outln!(
            "Saved draft {}. Send it with `catmail send {}`.",
            draft.id,
            draft.id
        )?;
    }
    Ok(())
}

pub(crate) async fn draft(client: &MailClient, cmd: DraftCommand, json: bool) -> Result<()> {
    // Account whose server Drafts folder should be synced after the mutation.
    let changed = match cmd {
        DraftCommand::List { account } => {
            let account = one_account(client, account.as_deref()).await?;
            let drafts = client.list_drafts(account.id).await?;
            if json {
                json::print_list::<JsonDraft, _>("drafts", &drafts)?;
            } else {
                print_drafts(&drafts)?;
            }
            None
        }
        DraftCommand::Show { id } => {
            let draft = get_draft(client, id).await?;
            if json {
                print_draft_json(&draft)?;
            } else {
                let identities = client.list_identities(draft.account_id).await?;
                let from = identities.iter().find(|i| i.id == draft.identity);
                print_draft(&draft, from)?;
            }
            None
        }
        DraftCommand::Edit {
            id,
            fields,
            no_quote,
        } => {
            let draft = get_draft(client, id).await?;
            let was_in = draft.account_id;
            let from = fields.from.resolve_for(client, &draft).await?;
            // Apply only specified fields; untouched fields preserve existing draft state.
            let changes = DraftChanges {
                from,
                quote: no_quote.then_some(None),
                ..fields.changes()?
            };
            let draft = client.update_draft(draft.id, changes).await?;
            if json {
                print_draft_json(&draft)?;
            } else {
                outln!("Saved draft {}.", draft.id)?;
            }
            if was_in != draft.account_id {
                // Draft moved accounts: delete the old server-side draft copy.
                save_to_server(client, was_in).await;
            }
            Some(draft.account_id)
        }
        DraftCommand::Attach { id, files } => {
            let account = get_draft(client, id).await?.account_id;
            let mut attached = Vec::new();
            for path in files {
                let a = client
                    .attach_file(DraftId(id), &path)
                    .await
                    .with_context(|| format!("failed to attach {}", path.display()))?;
                if !json {
                    outln!(
                        "Attached {} ({}) as {}.",
                        printable(&a.filename),
                        display::size(a.size),
                        a.id
                    )?;
                }
                attached.push(a);
            }
            if json {
                json::print_list::<JsonDraftAttachment, _>("attachments", &attached)?;
            }
            Some(account)
        }
        DraftCommand::Detach { attachment } => {
            let draft = client
                .remove_draft_attachment(DraftAttachmentId(attachment))
                .await?;
            if json {
                print_draft_json(&draft)?;
            } else {
                outln!("Removed attachment {attachment} from draft {}.", draft.id)?;
            }
            Some(draft.account_id)
        }
        DraftCommand::Rm { id } => {
            let account = get_draft(client, id).await?.account_id;
            client.delete_draft(DraftId(id)).await?;
            if !json {
                outln!("Deleted draft {id}.")?;
            }
            Some(account)
        }
    };
    if let Some(account) = changed {
        save_to_server(client, account).await;
    }
    Ok(())
}

/// Parsed To, Cc, and Bcc recipient lists (`None` if not specified).
type ParsedRecipients = [Option<Vec<Address>>; 3];

impl Recipients {
    fn parse(self) -> Result<ParsedRecipients> {
        let parse = |field: Option<String>| field.as_deref().map(parse_addresses).transpose();
        Ok([parse(self.to)?, parse(self.cc)?, parse(self.bcc)?])
    }
}

impl Fields {
    /// Converts provided CLI fields into `DraftChanges` (leaving `from` to be resolved
    /// asynchronously).
    fn changes(self) -> Result<DraftChanges> {
        let [to, cc, bcc] = self.recipients.parse()?;
        Ok(DraftChanges {
            from: None,
            subject: self.subject,
            to,
            cc,
            bcc,
            body: read_body(self.body, self.body_file.as_ref())?.map(DraftBody::plain),
            quote: None,
        })
    }
}

fn read_body(body: Option<String>, file: Option<&PathBuf>) -> Result<Option<String>> {
    let Some(path) = file else {
        return Ok(body);
    };
    let mut bytes = Vec::new();
    if path.as_os_str() == "-" {
        if io::stdin().is_terminal() {
            errln!("Type the message, then Ctrl-D:");
        }
        io::stdin().lock().read_to_end(&mut bytes)?;
    } else {
        bytes =
            std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    }
    String::from_utf8(bytes)
        .map(Some)
        .with_context(|| format!("{} is not UTF-8 text", path.display()))
}

async fn get_draft(client: &MailClient, id: i64) -> Result<Draft> {
    client
        .get_draft(DraftId(id))
        .await?
        .with_context(|| format!("no draft {id}"))
}

#[cfg(test)]
mod tests {
    use catmail_core::{NewAccount, Security, ServerConfig, Verify};
    use catmail_testkit::{FakeImap, ServerState};

    use super::*;
    use crate::test_support::{add_news_identity, client, synced};

    async fn client_with_account(dir: &std::path::Path) -> MailClient {
        let (client, _) = client(dir);
        let server = |host: &str| ServerConfig {
            host: host.into(),
            port: 993,
            security: Security::Tls,
        };
        client
            .add_account(
                NewAccount {
                    email: "a@example.com".into(),
                    display_name: None,
                    username: "a".into(),
                    imap: server("imap.example.com"),
                    smtp: server("smtp.example.com"),
                },
                "pw".into(),
                Verify::Skip,
            )
            .await
            .unwrap();
        client
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn from_picks_one_of_the_accounts_identities() {
        let dir = tempfile::tempdir().unwrap();
        let client = client_with_account(dir.path()).await;
        let account = client.list_accounts().await.unwrap().remove(0);
        let smtp = ServerConfig {
            host: "smtp.example.org".into(),
            port: 465,
            security: Security::Tls,
        };
        let identity = add_news_identity(&client, account.id, smtp).await;
        let args = |from: &str| Compose {
            account: None,
            fields: Fields {
                from: SendAs {
                    from: Some(from.into()),
                },
                recipients: Recipients {
                    to: None,
                    cc: None,
                    bcc: None,
                },
                subject: None,
                body: None,
                body_file: None,
            },
            attach: Vec::new(),
            send: false,
        };
        let err = compose(&client, args("other@example.org"), false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("identity list"), "{err:#}");
        assert!(client.list_drafts(account.id).await.unwrap().is_empty());

        compose(&client, args("news@example.org"), false)
            .await
            .unwrap();
        let drafts = client.list_drafts(account.id).await.unwrap();
        assert_eq!(drafts[0].identity, identity.id);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn answers_are_made_as_the_identity_from_names() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("hello");
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let smtp = ServerConfig {
            host: "smtp.example.org".into(),
            port: 465,
            security: Security::Tls,
        };
        let identity = add_news_identity(&client, account, smtp).await;
        let replying = |from: &str| Reply {
            id: 1,
            from: SendAs {
                from: Some(from.into()),
            },
            all: false,
            body: Some("thanks".into()),
            body_file: None,
            attach: Vec::new(),
            send: false,
        };
        let err = reply(&client, replying("other@example.org"), false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("identity list"), "{err:#}");
        assert!(client.list_drafts(account).await.unwrap().is_empty());

        reply(&client, replying("News@example.org"), false)
            .await
            .unwrap();
        let forwarding = Forward {
            id: 1,
            from: SendAs {
                from: Some(identity.id.to_string()),
            },
            recipients: Recipients {
                to: Some("bob@example.com".into()),
                cc: None,
                bcc: None,
            },
            body: Some("fyi".into()),
            body_file: None,
            attach: Vec::new(),
            as_attachment: false,
            send: false,
        };
        forward(&client, forwarding, false).await.unwrap();
        let drafts = client.list_drafts(account).await.unwrap();
        assert_eq!(drafts.len(), 2);
        assert!(
            drafts.iter().all(|d| d.identity == identity.id),
            "{drafts:?}"
        );
        // Drafts are returned newest-first.
        assert_eq!(drafts[0].text, "fyi", "{drafts:?}");
        assert!(drafts[0].quote.is_some(), "{drafts:?}");
        assert_eq!(drafts[0].to[0].email, "bob@example.com");
        assert_eq!(drafts[1].text, "thanks", "{drafts:?}");
        assert!(drafts[1].quote.is_some(), "{drafts:?}");

        // Forwarded as attachment: no inline quote, full original attached as `.eml`.
        let forwarding = Forward {
            id: 1,
            from: SendAs { from: None },
            recipients: Recipients {
                to: Some("bob@example.com".into()),
                cc: None,
                bcc: None,
            },
            body: Some("original attached".into()),
            body_file: None,
            attach: Vec::new(),
            as_attachment: true,
            send: false,
        };
        forward(&client, forwarding, false).await.unwrap();
        let drafts = client.list_drafts(account).await.unwrap();
        assert_eq!(drafts[0].text, "original attached", "{drafts:?}");
        assert!(drafts[0].quote.is_none(), "{drafts:?}");
        let draft = client.get_draft(drafts[0].id).await.unwrap().unwrap();
        let attached: Vec<_> = draft
            .attachments
            .iter()
            .map(|a| a.mime_type.as_str())
            .collect();
        assert_eq!(attached, ["message/rfc822"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn draft_edit_from_another_accounts_address_moves_the_draft() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("hello");
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, alice) = synced(&fake, dir.path()).await;
        let mut new = catmail_core::test_support::local_account("alice", fake.port(), fake.port());
        new.email = "bob@example.org".into();
        let bob = client
            .add_account(new, "pw".into(), Verify::Skip)
            .await
            .unwrap()
            .id;
        let edit = |id: DraftId, from: &str| DraftCommand::Edit {
            id: id.0,
            fields: Fields {
                from: SendAs {
                    from: Some(from.into()),
                },
                recipients: Recipients {
                    to: None,
                    cc: None,
                    bcc: None,
                },
                subject: None,
                body: None,
                body_file: None,
            },
            no_quote: false,
        };
        let new = client
            .create_draft(alice, None, DraftContent::default(), Vec::new())
            .await
            .unwrap();
        draft(&client, edit(new.id, "Bob@example.org"), false)
            .await
            .unwrap();
        let moved = client.get_draft(new.id).await.unwrap().unwrap();
        assert_eq!(moved.account_id, bob);

        let answer = client
            .reply(MessageId(1), false, None, String::new(), Vec::new())
            .await
            .unwrap();
        let err = draft(&client, edit(answer.id, "bob@example.org"), false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("identity list"), "{err:#}");
        let kept = client.get_draft(answer.id).await.unwrap().unwrap();
        assert_eq!(kept.account_id, alice);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_command_leaves_no_draft() {
        let dir = tempfile::tempdir().unwrap();
        let client = client_with_account(dir.path()).await;
        let missing = dir.path().join("missing.pdf");

        let args = Compose {
            account: None,
            fields: Fields {
                from: SendAs { from: None },
                recipients: Recipients {
                    to: Some("b@example.com".into()),
                    cc: None,
                    bcc: None,
                },
                subject: Some("hi".into()),
                body: None,
                body_file: None,
            },
            attach: vec![missing.clone()],
            send: true,
        };
        let err = compose(&client, args, false).await.unwrap_err();
        assert!(format!("{err:#}").contains("missing.pdf"), "{err:#}");

        let args = Reply {
            id: 1,
            from: SendAs { from: None },
            all: false,
            body: None,
            body_file: Some(missing.clone()),
            attach: Vec::new(),
            send: false,
        };
        let err = reply(&client, args, false).await.unwrap_err();
        assert!(format!("{err:#}").contains("failed to read"), "{err:#}");

        let forwarding = |to: Option<&str>, body_file: Option<PathBuf>, send| Forward {
            id: 1,
            from: SendAs { from: None },
            recipients: Recipients {
                to: to.map(Into::into),
                cc: None,
                bcc: None,
            },
            body: None,
            body_file,
            attach: Vec::new(),
            as_attachment: false,
            send,
        };
        let err = forward(
            &client,
            forwarding(Some("b@example.com"), Some(missing.clone()), false),
            false,
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("failed to read"), "{err:#}");
        let err = forward(
            &client,
            forwarding(Some("not an address"), None, false),
            false,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("not an email address"),
            "{err:#}"
        );
        let err = forward(&client, forwarding(None, None, true), false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("needs a recipient"), "{err:#}");
        let args = Compose {
            account: None,
            fields: Fields {
                from: SendAs { from: None },
                recipients: Recipients {
                    to: None,
                    cc: None,
                    bcc: None,
                },
                subject: Some("s".into()),
                body: Some("b".into()),
                body_file: None,
            },
            attach: Vec::new(),
            send: true,
        };
        let err = compose(&client, args, false).await.unwrap_err();
        assert!(format!("{err:#}").contains("needs a recipient"), "{err:#}");

        let account = client.list_accounts().await.unwrap()[0].id;
        assert!(client.list_drafts(account).await.unwrap().is_empty());
    }
}
