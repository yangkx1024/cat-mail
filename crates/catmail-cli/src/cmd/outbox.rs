//! Outbound mail: `send` and `outbox`. The CLI has no background sender, so these
//! commands flush the outbox synchronously.

use std::collections::BTreeMap;

use anyhow::Result;
use catmail_core::{
    DraftId, FlushReport, MailClient, OutboxEntry, OutboxId, OutboxStatus, ReportedError,
};
use clap::Subcommand;

use crate::cmd::ops::save_to_server;
use crate::exit::{Exit, Outcome};
use crate::json::{self, JsonOutboxEntry};
use crate::output::{Login, errln, login_hint, outln, print_outbox, printable};

#[derive(Subcommand)]
pub(crate) enum OutboxCommand {
    /// List outgoing messages not yet sent and saved
    List,
    /// Send queued messages and save sent copies to Sent now
    Flush,
    /// Retry a failed or unknown send (note: unknown sends may duplicate delivery), or
    /// retry saving an already-sent message to Sent
    Retry { id: i64 },
    /// Confirm that an unknown-outcome message was delivered and proceed to saving to Sent
    MarkSent { id: i64 },
    /// Cancel an outbox entry (unsent messages return to drafts)
    Cancel { id: i64 },
}

/// Queues `id` in the outbox, flushes its account's outbox, and reports the result.
pub(crate) async fn send(client: &MailClient, id: DraftId, json: bool) -> Result<()> {
    let queued = client.send_draft(id).await?;
    let account = queued.account_id;
    flush_and_report(client, queued, json).await?;
    // Remove the server-side draft copy now that the message has been sent.
    save_to_server(client, account).await;
    Ok(())
}

async fn flush_and_report(client: &MailClient, entry: OutboxEntry, json: bool) -> Result<()> {
    let FlushReport { entries, errors } = client.flush_outbox(entry.account_id).await?;
    let entry = entries
        .into_iter()
        .find(|e| e.id == entry.id)
        .unwrap_or(entry);
    let blocked = errors.get(&entry.identity).filter(|e| blocks(e));
    let hint = match blocked {
        Some(e) => sending_hint(client, &entry, e).await,
        None => None,
    };
    report(&entry, blocked, hint, json)
}

/// Returns the CLI command to fix the identity's credentials when `error` is auth-related.
async fn sending_hint(
    client: &MailClient,
    entry: &OutboxEntry,
    error: &ReportedError,
) -> Option<String> {
    let account = client.get_account(entry.account_id).await.ok()??;
    let identities = client.list_identities(account.id).await.ok()?;
    let login = match identities.iter().find(|i| i.id == entry.identity) {
        Some(identity) => Login::Sending(&account, identity),
        None => Login::Account(&account),
    };
    login_hint(error.kind, login)
}

/// Returns true if an identity-level flush error is permanent (e.g., rejected credentials
/// or invalid server config), meaning retries will fail until the user fixes it.
fn blocks(error: &ReportedError) -> bool {
    !error.transient
}

pub(crate) async fn outbox(client: &MailClient, cmd: OutboxCommand, json: bool) -> Result<()> {
    match cmd {
        OutboxCommand::List => {
            let entries = client.list_outbox(None).await?;
            if json {
                json::print_list::<JsonOutboxEntry, _>("entries", &entries)?;
            } else {
                print_outbox(&entries)?;
            }
        }
        OutboxCommand::Flush => {
            // Flush all accounts concurrently so one unreachable server doesn't stall others.
            let mut flushes = tokio::task::JoinSet::new();
            for account in client.list_accounts().await? {
                let client = client.clone();
                flushes.spawn(async move { (account.id, client.flush_outbox(account.id).await) });
            }
            // Collect per-account errors without hiding outcomes from other accounts.
            let (mut results, mut errors) = (Vec::new(), Vec::new());
            let mut cant_send = BTreeMap::new();
            for (account, flushed) in flushes.join_all().await {
                match flushed {
                    Ok(FlushReport { entries, errors }) => {
                        results.extend(entries);
                        let blocked = errors.into_iter().filter(|(_, e)| blocks(e));
                        cant_send.extend(blocked.map(|(identity, e)| (identity, (account, e))));
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            for (identity, (account, e)) in &cant_send {
                errors.push(format!(
                    "account {account} can't send as identity {identity}: {}",
                    printable(&e.message)
                ));
            }
            results.sort_by_key(|e| e.id);
            if json {
                json::print_list::<JsonOutboxEntry, _>("entries", &results)?;
            } else if !results.is_empty() {
                print_outbox(&results)?;
            } else if errors.is_empty() {
                outln!("Nothing to send.")?;
            }
            // Match `catmail send`: fail unless every message finished sending/saving.
            let failed = (!errors.is_empty()).then_some(Outcome::Failed);
            let unsent = results
                .iter()
                .filter_map(|e| unsent(e.status, cant_send.contains_key(&e.identity)))
                .max();
            if unsent.is_some() {
                errors.push("not everything was sent; `catmail outbox` shows why".into());
            }
            if let Some(outcome) = failed.max(unsent) {
                return Err(Exit::new(outcome, errors.join("\n")).into());
            }
        }
        OutboxCommand::Retry { id } => {
            let entry = client.retry_outbox(OutboxId(id)).await?;
            flush_and_report(client, entry, json).await?;
        }
        OutboxCommand::MarkSent { id } => {
            let entry = client.mark_outbox_sent(OutboxId(id)).await?;
            flush_and_report(client, entry, json).await?;
        }
        OutboxCommand::Cancel { id } => {
            let entry = client.cancel_outbox(OutboxId(id)).await?;
            if json {
                json::print_keyed("entry", &JsonOutboxEntry::from(&entry))?;
            } else if entry.status.went_out() {
                outln!("Removed {id}; the message was sent but not saved to Sent.")?;
            } else if let Some(draft) = entry.draft_id {
                outln!("Cancelled {id}; it is draft {draft} again.")?;
            } else {
                outln!("Cancelled {id}.")?;
            }
        }
    }
    Ok(())
}

/// Maps an unsent entry's `status` (and whether its identity [`blocks`]) to an exit
/// [`Outcome`]; returns `None` if already sent.
fn unsent(status: OutboxStatus, blocked: bool) -> Option<Outcome> {
    Some(match status {
        _ if status.went_out() => return None,
        OutboxStatus::Failed => Outcome::Failed,
        OutboxStatus::Unknown => Outcome::Unknown,
        // Queued locally, but requires user action on the identity before it can send.
        _ if blocked => Outcome::Failed,
        _ => Outcome::Queued,
    })
}

/// Prints the send outcome and actionable next steps; returns an [`Exit`] error unless
/// the message went out. `blocked` and `hint` explain non-transient identity failures.
fn report(
    entry: &OutboxEntry,
    blocked: Option<&ReportedError>,
    hint: Option<String>,
    json: bool,
) -> Result<()> {
    if json {
        json::print_keyed("entry", &JsonOutboxEntry::from(entry))?;
    }
    let id = entry.id;
    let error = printable(entry.last_error.as_deref().unwrap_or("unknown error"));
    let message = match entry.status {
        OutboxStatus::Done => {
            if !json {
                outln!("Sent.")?;
            }
            return Ok(());
        }
        OutboxStatus::Accepted | OutboxStatus::Unsaved => {
            errln!(
                "Sent, but saving a copy to Sent failed: {}\n\
                 `catmail outbox retry {id}` tries again.",
                error
            );
            return Ok(());
        }
        OutboxStatus::Queued | OutboxStatus::Sending if let Some(e) = blocked => format!(
            "can't send: {}\n{}The message waits in the outbox; `catmail outbox flush` sends \
             it once the account works, `catmail outbox cancel {id}` makes it a draft again.",
            printable(&e.message),
            hint.map(|h| format!("{h}. ")).unwrap_or_default()
        ),
        OutboxStatus::Queued | OutboxStatus::Sending => format!(
            "not sent yet: {error}\n`catmail outbox flush` tries again; \
             `catmail outbox cancel {id}` makes it a draft again."
        ),
        OutboxStatus::Failed => format!(
            "the message wasn't sent: {error}\n\
             `catmail outbox cancel {id}` makes it a draft again to fix it; \
             `catmail outbox retry {id}` sends it as it is."
        ),
        OutboxStatus::Unknown => format!(
            "the connection was lost after the message was handed over, so it may or may \
             not have been delivered: {error}\n\
             Check with a recipient, then `catmail outbox mark-sent {id}` if it arrived, \
             `catmail outbox retry {id}` to send it again (it may arrive twice), or \
             `catmail outbox cancel {id}`."
        ),
    };
    let outcome =
        unsent(entry.status, blocked.is_some()).expect("only messages that didn't go out get here");
    Err(Exit::new(outcome, message).into())
}

#[cfg(test)]
mod tests {
    use catmail_core::{Address, DraftContent};
    use catmail_testkit::{FakeImap, FakeSmtp, ServerState, SmtpState};

    use super::*;
    use crate::exit::outcome;
    use crate::test_support::{add_news_identity, synced_with_smtp};

    #[tokio::test(flavor = "multi_thread")]
    async fn exit_code_says_how_a_send_ended() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced_with_smtp(&fake, smtp.port(), dir.path()).await;
        let send_to = |to: &str| {
            let content = DraftContent {
                subject: "hi".into(),
                to: vec![Address {
                    name: None,
                    email: to.into(),
                }],
                ..DraftContent::default()
            };
            let client = client.clone();
            async move {
                let draft = client
                    .create_draft(account, None, content, Vec::new())
                    .await
                    .unwrap();
                send(&client, draft.id, false).await
            }
        };

        send_to("b@example.com").await.unwrap();

        smtp.state().faults.drop_after_data = 1;
        let err = send_to("b@example.com").await.unwrap_err();
        assert_eq!(outcome(&err), Outcome::Unknown, "{err:#}");

        smtp.state()
            .faults
            .reject_recipients
            .push(("nobody@example.com".into(), 550));
        let err = send_to("nobody@example.com").await.unwrap_err();
        assert_eq!(outcome(&err), Outcome::Failed, "{err:#}");

        smtp.state().faults.unavailable = 100;
        let err = send_to("b@example.com").await.unwrap_err();
        assert_eq!(outcome(&err), Outcome::Queued, "{err:#}");

        // Flush retries only `Queued` entries; `Failed` and `Unknown` wait for user action.
        let err = outbox(&client, OutboxCommand::Flush, false)
            .await
            .unwrap_err();
        assert_eq!(outcome(&err), Outcome::Queued, "{err:#}");
        smtp.state().faults.unavailable = 0;
        outbox(&client, OutboxCommand::Flush, false).await.unwrap();

        // A rejected login leaves the message queued, but returns `Failed` because
        // retrying unchanged cannot succeed.
        smtp.state().faults.reject_login = true;
        let err = send_to("b@example.com").await.unwrap_err();
        assert_eq!(outcome(&err), Outcome::Failed, "{err:#}");
        assert!(err.to_string().contains("can't send"), "{err:#}");
        let err = outbox(&client, OutboxCommand::Flush, false)
            .await
            .unwrap_err();
        assert_eq!(outcome(&err), Outcome::Failed, "{err:#}");
        smtp.state().faults.reject_login = false;
        outbox(&client, OutboxCommand::Flush, false).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_flush_says_fix_it_when_one_identity_needs_fixing() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let smtp = FakeSmtp::start(SmtpState::new("alice", "pw")).await;
        let service = FakeSmtp::start(SmtpState::new("resend", "key")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced_with_smtp(&fake, smtp.port(), dir.path()).await;
        let through = catmail_core::test_support::local_server(service.port());
        let identity = add_news_identity(&client, account, through).await;
        let queue = |identity| {
            let content = DraftContent {
                subject: "hi".into(),
                to: vec![Address {
                    name: None,
                    email: "b@example.com".into(),
                }],
                ..DraftContent::default()
            };
            let client = client.clone();
            async move {
                let draft = client
                    .create_draft(account, identity, content, Vec::new())
                    .await
                    .unwrap();
                client.send_draft(draft.id).await.unwrap();
            }
        };

        // One identity has rejected credentials while the other server is temporarily down:
        // flush reports `Outcome::Failed` because retrying as-is won't clear all mail.
        service.state().faults.reject_login = true;
        smtp.state().faults.unavailable = 100;
        queue(Some(identity.id)).await;
        queue(None).await;
        let err = outbox(&client, OutboxCommand::Flush, false)
            .await
            .unwrap_err();
        assert_eq!(outcome(&err), Outcome::Failed, "{err:#}");
        assert!(
            err.to_string()
                .contains(&format!("can't send as identity {}", identity.id)),
            "{err:#}"
        );
    }
}
