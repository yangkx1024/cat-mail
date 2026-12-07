//! CLI command handlers and shared lookup helpers. Formatting lives in `output.rs`
//! (tables) and `json.rs` (`--json`).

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

/// Reads a secret line from stdin when `from_stdin` is true, or prompts interactively on
/// the terminal. `flag` names the CLI flag suggested when stdin is not a terminal.
pub(crate) fn secret_line(from_stdin: bool, prompt: &str, flag: &str) -> Result<SecretString> {
    if from_stdin {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        // Trim in place so no unzeroed copy is left behind.
        let len = line.trim_end_matches(['\r', '\n']).len();
        line.truncate(len);
        return Ok(line.into());
    }
    if !io::stdin().is_terminal() {
        bail!("stdin is not a terminal; use {flag} to pipe it");
    }
    Ok(rpassword::prompt_password(prompt)?.into())
}

/// Prompts on stderr and returns true if the user answers yes.
pub(crate) async fn confirmed(question: &str) -> Result<bool> {
    crate::output::prompt(question);
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await??;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// Resolves the account named by `selector`, or returns the sole account if omitted.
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

/// Resolves an account by numeric ID or email address.
pub(crate) async fn resolve_account(client: &MailClient, selector: &str) -> Result<Account> {
    let found = match selector.parse::<i64>() {
        Ok(id) => client.get_account(AccountId(id)).await?,
        Err(_) => client.find_account_by_email(selector).await?,
    };
    found.with_context(|| format!("no account matches `{selector}`"))
}

/// Looks up `name` in `account` via [`MailClient::find_folder`], failing if missing.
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

/// Fetches summary headers for `id`, failing if the message does not exist.
pub(crate) async fn summary(client: &MailClient, id: MessageId) -> Result<MessageSummary> {
    client
        .message_summaries(vec![id])
        .await?
        .into_iter()
        .next()
        .with_context(|| format!("message {id} not found"))
}

/// Loads all folders for `accounts`, indexed by ID for display and label resolution.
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
