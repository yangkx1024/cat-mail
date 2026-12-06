//! The commands, one module per group, and the lookups they share. How results look
//! is `output.rs` for people and `json.rs` for scripts.

pub(crate) mod account;
pub(crate) mod backup;
pub(crate) mod compose;
pub(crate) mod folder;
pub(crate) mod gc;
pub(crate) mod identity;
pub(crate) mod mcp;
pub(crate) mod ops;
pub(crate) mod outbox;
pub(crate) mod read;
pub(crate) mod rules;
pub(crate) mod search;
pub(crate) mod sync;
pub(crate) mod watch;

use std::collections::HashMap;
use std::io::{self, BufRead, IsTerminal};

use anyhow::{Context, Result, bail};
use catmail_core::{
    Account, AccountId, Folder, FolderId, MailClient, MessageCursor, MessageId, MessageSummary,
    SecretString,
};

/// A secret the user gives: a line of stdin (without its end) when `from_stdin`, else
/// asked for at the terminal with `prompt`. `flag` is the option that pipes it, named
/// when there is no terminal to ask at.
pub(crate) fn secret_line(from_stdin: bool, prompt: &str, flag: &str) -> Result<SecretString> {
    if from_stdin {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        // Trimmed in place, so no copy is left behind unzeroed.
        let len = line.trim_end_matches(['\r', '\n']).len();
        line.truncate(len);
        return Ok(line.into());
    }
    if !io::stdin().is_terminal() {
        bail!("stdin is not a terminal; use {flag} to pipe it");
    }
    Ok(rpassword::prompt_password(prompt)?.into())
}

/// Whether the user answers yes on stdin.
pub(crate) async fn confirmed(question: &str) -> Result<bool> {
    crate::output::prompt(question);
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await??;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// The account `selector` names, or the only account there is.
pub(crate) async fn one_account(client: &MailClient, selector: Option<&str>) -> Result<Account> {
    match selector {
        Some(selector) => resolve_account(client, selector).await,
        None => {
            let mut accounts = client.list_accounts().await?;
            match accounts.len() {
                0 => bail!("no accounts; add one with `catmail account add`"),
                1 => Ok(accounts.remove(0)),
                _ => bail!("there are several accounts; choose one with --account"),
            }
        }
    }
}

/// Accepts either a numeric id or an email address.
pub(crate) async fn resolve_account(client: &MailClient, selector: &str) -> Result<Account> {
    let found = match selector.parse::<i64>() {
        Ok(id) => client.get_account(AccountId(id)).await?,
        Err(_) => client.find_account_by_email(selector).await?,
    };
    found.with_context(|| format!("no account matches `{selector}`"))
}

/// The account's folder of that name (see [`MailClient::find_folder`]); fails if there is
/// none.
pub(crate) async fn find_folder(
    client: &MailClient,
    account: AccountId,
    name: &str,
) -> Result<Folder> {
    client
        .find_folder(account, name)
        .await?
        .with_context(|| format!("no folder `{name}` in account {account}"))
}

pub(crate) async fn cursor_after(
    client: &MailClient,
    id: Option<i64>,
) -> Result<Option<MessageCursor>> {
    let Some(id) = id else {
        return Ok(None);
    };
    Ok(Some(summary(client, MessageId(id)).await?.cursor()))
}

/// Message `id` without its body; fails if there is no such message.
pub(crate) async fn summary(client: &MailClient, id: MessageId) -> Result<MessageSummary> {
    client
        .message_summaries(vec![id])
        .await?
        .into_iter()
        .next()
        .with_context(|| format!("message {id} not found"))
}

/// The accounts' folders, by id: for FOLDER columns, and the names of labels.
pub(crate) async fn account_folders(
    client: &MailClient,
    accounts: impl IntoIterator<Item = AccountId>,
) -> Result<HashMap<FolderId, Folder>> {
    let mut folders = HashMap::new();
    for account in accounts {
        for folder in client.list_folders(account).await? {
            folders.insert(folder.id, folder);
        }
    }
    Ok(folders)
}
