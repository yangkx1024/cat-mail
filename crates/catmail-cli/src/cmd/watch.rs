//! `catmail watch`: stream background sync events to stdout in the foreground.

use std::collections::HashMap;
use std::future::Future;

use anyhow::{Result, bail};
use catmail_core::{Account, AccountId, Event, MailClient, RecvError};

use crate::json::{self, JsonEvent};
use crate::output::{Login, errln, login_hint, outln, printable, stdout_closed};

/// Streams sync events until `stop` resolves. Requires a client opened with background
/// sync (`resident`).
pub(crate) async fn watch(
    client: &MailClient,
    json: bool,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    // Background sync starts on `open()`, so early startup events may precede subscribing;
    // only their printed lines are skipped.
    let mut events = client.subscribe();
    let accounts = client.list_accounts().await?;
    if accounts.is_empty() {
        bail!("no accounts; add one with `catmail account add`");
    }
    if !json {
        let emails: Vec<_> = accounts.iter().map(|a| printable(&a.email)).collect();
        errln!("Watching {}; press Ctrl-C to stop", emails.join(", "));
    }
    // Account list is static while running since this process holds the store lock.
    let accounts: HashMap<AccountId, Account> = accounts.into_iter().map(|a| (a.id, a)).collect();
    let mut stop = std::pin::pin!(stop);
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = &mut stop => return Ok(()),
        };
        let mut batch = match event {
            Ok(event) => vec![event],
            // Lagged events only miss log output; state is already persisted in SQLite.
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return Ok(()),
        };
        // Coalesce duplicate folder events emitted across consecutive sync batches.
        while let Ok(event) = events.try_recv() {
            if !batch.contains(&event) {
                batch.push(event);
            }
        }
        for event in batch {
            if json {
                json::print_line(&JsonEvent::from(&event))?;
            } else if let Some(line) = describe(client, &accounts, &event).await? {
                let time = jiff::ZonedDateTime::now().strftime("%H:%M:%S");
                outln!("{time} {line}")?;
            }
        }
        // Exit cleanly once stdout pipe closes, matching Ctrl-C.
        if stdout_closed() {
            return Ok(());
        }
    }
}

/// Formats a human-readable line for `event`, returning `None` for events omitted in
/// text mode.
async fn describe(
    client: &MailClient,
    accounts: &HashMap<AccountId, Account>,
    event: &Event,
) -> Result<Option<String>> {
    let email = |account| printable(accounts.get(&account).map_or("?", |a| a.email.as_str()));
    Ok(match *event {
        Event::MessagesChanged { account, folder } => {
            let Some(folder) = client.get_folder(folder).await? else {
                return Ok(None);
            };
            Some(format!(
                "{} {}: {} messages, {} unread",
                email(account),
                printable(&folder.name),
                folder.total_count,
                folder.unread_count
            ))
        }
        Event::NewMail {
            account,
            ref messages,
        } => {
            let n = messages.len();
            let noun = if n == 1 { "message" } else { "messages" };
            Some(format!("{}: {n} new {noun}", email(account)))
        }
        Event::FoldersChanged { account } => Some(format!("{}: folders changed", email(account))),
        Event::ChangesRefused { account } => Some(format!(
            "{}: changes refused and undone; see `catmail ops list`",
            email(account)
        )),
        // `watch` disables background sending, so only report sync status.
        Event::AccountStatusChanged { account } => {
            let status = client.account_status(account);
            Some(match status.sync {
                Some(problem) => {
                    let login = accounts
                        .get(&account)
                        .map_or(Login::Unknown, Login::Account);
                    let hint = login_hint(problem.error.kind, login);
                    format!(
                        "{}: can't sync: {}{}",
                        email(account),
                        printable(&problem.error.to_string()),
                        hint.map(|h| format!("; {h}")).unwrap_or_default()
                    )
                }
                None if status.syncing => format!("{}: syncing", email(account)),
                None => format!("{}: synced", email(account)),
            })
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use catmail_core::MessageId;
    use catmail_testkit::{FakeImap, ServerState};

    use super::*;
    use crate::test_support::synced;

    #[tokio::test(flavor = "multi_thread")]
    async fn describes_changes() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("one");
        state.inbox().append_simple("two");
        state.inbox().set_flags(1, &["\\Seen"]);
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, account) = synced(&fake, dir.path()).await;
        let account = client.get_account(account).await.unwrap().unwrap();
        let inbox = client
            .find_folder(account.id, "INBOX")
            .await
            .unwrap()
            .unwrap();
        let emails = HashMap::from([(account.id, account.clone())]);

        let changed = Event::MessagesChanged {
            account: account.id,
            folder: inbox.id,
        };
        assert_eq!(
            describe(&client, &emails, &changed)
                .await
                .unwrap()
                .as_deref(),
            Some("alice@example.com INBOX: 2 messages, 1 unread")
        );
        let new_mail = Event::NewMail {
            account: account.id,
            messages: vec![MessageId(1), MessageId(2)],
        };
        assert_eq!(
            describe(&client, &emails, &new_mail)
                .await
                .unwrap()
                .as_deref(),
            Some("alice@example.com: 2 new messages")
        );
        let sent = Event::OutboxChanged {
            account: account.id,
        };
        assert_eq!(describe(&client, &emails, &sent).await.unwrap(), None);
        let refused = Event::ChangesRefused {
            account: account.id,
        };
        assert_eq!(
            describe(&client, &emails, &refused)
                .await
                .unwrap()
                .as_deref(),
            Some("alice@example.com: changes refused and undone; see `catmail ops list`")
        );

        fake.state().faults.reject_login = true;
        assert!(client.sync_account(account.id).await.is_err());
        let status = Event::AccountStatusChanged {
            account: account.id,
        };
        let line = describe(&client, &emails, &status).await.unwrap().unwrap();
        assert!(
            line.starts_with("alice@example.com: can't sync: login rejected"),
            "{line}"
        );
        let hint = format!(
            "; `catmail account password {}` takes its password again",
            account.id
        );
        assert!(line.ends_with(&hint), "{line}");

        // Exits immediately when `stop` is already ready.
        watch(&client, false, async {}).await.unwrap();
    }
}
