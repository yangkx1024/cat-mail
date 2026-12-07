#![forbid(unsafe_code)]

mod cmd;
mod exit;
mod files;
mod json;
mod output;
#[cfg(test)]
mod test_support;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use catmail_core::{Config, DraftId, MailClient};
use catmail_mcp::Tokens;
use clap::{Parser, Subcommand};

use crate::cmd::{
    account, backup, compose, folder, gc, identity, mcp, ops, outbox, read, rules, search, sync,
    watch,
};
use crate::output::{errln, printable_text};

#[derive(Parser)]
#[command(
    name = "catmail",
    version = catmail_core::VERSION,
    about = "catmail from the terminal",
    after_help = concat!(
        "Exit status:\n",
        "  0  done\n",
        "  1  failed\n",
        "  2  wrong usage\n",
        "  3  not done yet, but kept: `catmail sync`, `ops flush` or `outbox flush` does it\n",
        "  4  a message may or may not have been delivered; see `catmail outbox`\n",
        "  141  nothing failed, but stdout was closed before the end, as `| head` does",
    )
)]
struct Cli {
    /// Directory for the database and blobs [default: platform data dir]
    #[arg(long, global = true, env = "CATMAIL_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Directory for settings and MCP tokens, shared with the desktop app
    /// [default: platform config dir]
    #[arg(long, global = true, env = "CATMAIL_CONFIG_DIR")]
    config_dir: Option<PathBuf>,

    /// Print machine-readable JSON instead of tables
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage accounts
    #[command(subcommand)]
    Account(account::AccountCommand),
    /// Manage additional addresses an account sends as
    #[command(subcommand)]
    Identity(identity::IdentityCommand),
    /// Fetch folders and message headers from the server
    Sync {
        /// Account ID or email address [default: all accounts]
        account: Option<String>,
    },
    /// Keep all accounts in sync until interrupted, printing changes: new mail arrives
    /// as the server announces it (IDLE), other folders sync every 15 minutes, and local
    /// message changes are pushed immediately
    Watch,
    /// Keep all accounts in sync like `watch` (plus sending) and serve mail to AI
    /// agents over MCP until interrupted
    Serve(mcp::Serve),
    /// Manage bearer tokens for AI agents connecting to `catmail serve`
    #[command(subcommand)]
    Mcp(mcp::McpCommand),
    /// List folders, or the messages in a folder
    Ls(search::Ls),
    /// Create, rename, or delete folders (labels on Gmail) immediately on the server
    #[command(subcommand)]
    Folder(folder::FolderCommand),
    /// Show a message, downloading its body first (stays unread on the server)
    Read(read::Read),
    /// Save an attachment, downloading it first if needed
    Attachment(read::SaveAttachment),
    /// Search subjects, addresses, and downloaded bodies
    Search(search::Search),
    /// Mark messages read or unread, flagged or unflagged
    Mark(ops::Mark),
    /// Move messages to another folder
    #[command(name = "mv")]
    Move(ops::Move),
    /// Archive messages (move to Archive, or remove from INBOX on Gmail)
    Archive(ops::Archive),
    /// Move messages to Trash, or delete them permanently
    #[command(name = "rm")]
    Remove(ops::Remove),
    /// Add or remove Gmail labels on messages
    Label(ops::Label),
    /// Manage local message changes not yet synced to the server [default: list]
    Ops {
        #[command(subcommand)]
        command: Option<ops::OpsCommand>,
    },
    /// Write a new message, saved as a draft unless sent with --send
    Compose(compose::Compose),
    /// Reply to a message, quoting it; saved as a draft unless sent with --send
    Reply(compose::Reply),
    /// Forward a message with its attachments; saved as a draft unless sent with --send
    Forward(compose::Forward),
    /// List, show, edit, or delete drafts
    #[command(subcommand)]
    Draft(compose::DraftCommand),
    /// Send a draft now and save a copy to Sent
    Send {
        /// Draft ID, as shown by `catmail draft list`
        draft: i64,
    },
    /// Manage queued outgoing messages not yet sent and saved [default: list]
    Outbox {
        #[command(subcommand)]
        command: Option<outbox::OutboxCommand>,
    },
    /// Manage rules for sorting arriving mail and agent-proposed rule drafts
    /// [default: list]
    Rules {
        #[command(subcommand)]
        command: Option<rules::RulesCommand>,
    },
    /// Send mail from an address (or `@domain`) to Junk across all accounts
    Block {
        /// Address or domain, e.g. spam@example.com or @example.com
        address: String,
    },
    /// Remove an address (or `@domain`) from the blocked list
    Unblock { address: String },
    /// List blocked addresses
    Blocked,
    /// Delete unreferenced stored message bodies and attachments
    Gc,
    /// Back up accounts, identities, rules, blocked senders, drafts, outbox, and settings
    /// to a file (excludes mail and passwords by default)
    Backup(backup::Backup),
    /// Restore local data from a backup file (mail is fetched on sync unless --full)
    Restore(backup::Restore),
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = run().await;
    // Escape server-supplied error text while preserving newlines for trailing hints.
    if let Err(e) = &result {
        errln!("Error: {}", printable_text(&format!("{e:#}")));
        let kind = e
            .chain()
            .find_map(|e| e.downcast_ref::<catmail_core::Error>());
        let hint = kind.and_then(|e| match e {
            catmail_core::Error::NoPassword(_) => Some(output::NO_PASSWORD_HINT.to_owned()),
            e => output::login_hint(e.kind(), output::Login::Unknown),
        });
        if let Some(hint) = hint {
            errln!("{hint}");
        }
    }
    ExitCode::from(exit::code(&result, output::stdout_closed()))
}

/// Adds context when opening the store fails, noting background app residency.
pub(crate) fn open_failed(e: catmail_core::Error) -> anyhow::Error {
    let context = match e {
        catmail_core::Error::AlreadyRunning(_) => {
            "failed to open the local mail store (the catmail app keeps running after its \
             window is closed; quit it first)"
        }
        _ => "failed to open the local mail store",
    };
    anyhow::Error::new(e).context(context)
}

async fn run() -> Result<()> {
    catmail_core::logging::init(&format!("catmail=info,{}", catmail_mcp::LOG_FILTER));

    let cli = Cli::parse();
    // Shared with the desktop app so settings can be included in backups.
    let config_dir = cli.config_dir.clone().or_else(Config::platform_config_dir);
    let tokens = || -> Result<Tokens> {
        let dir = config_dir.clone();
        Ok(Tokens::new(
            dir.context("no config directory; use --config-dir")?,
        ))
    };
    // Tokens live in a separate file, so token management works while `serve` runs.
    if let Command::Mcp(command) = cli.command {
        return mcp::mcp(&tokens()?, command, cli.json);
    }
    // `--check` only reads the backup file, so skip creating a data directory or log.
    if let Command::Restore(args) = &cli.command
        && args.only_checks()
    {
        return backup::check(args, cli.json).await;
    }
    let config = match cli.data_dir {
        Some(dir) => Config::with_data_dir(dir),
        None => Config::platform_default()?,
    };
    catmail_core::logging::write_file(&config, "cli");
    let open =
        move || MailClient::builder(config.clone()).runtime(tokio::runtime::Handle::current());
    // Restore replaces the data directory before an engine opens it.
    if let Command::Restore(args) = cli.command {
        return backup::restore(open, args, config_dir, cli.json).await;
    }
    let builder = open();
    // Resident commands hold the store lock (preventing `catmail gc`), so they run GC
    // themselves.
    let builder = match &cli.command {
        Command::Serve(_) => builder.resident(),
        // `watch` only syncs; sending happens explicitly via `send` and `outbox flush`.
        Command::Watch => builder.resident().send_in_background(false),
        _ => builder,
    };
    let client = builder.open().map_err(open_failed)?;

    match cli.command {
        Command::Account(cmd) => account::account(&client, cmd, cli.json).await,
        Command::Identity(cmd) => identity::identity(&client, cmd, cli.json).await,
        Command::Sync { account } => sync::sync(&client, account.as_deref(), cli.json).await,
        Command::Watch => watch::watch(&client, cli.json, interrupted()).await,
        Command::Serve(args) => mcp::serve(&client, tokens()?, args, interrupted()).await,
        Command::Mcp(_) => unreachable!("handled before opening the engine"),
        Command::Ls(args) => search::ls(&client, args, cli.json).await,
        Command::Folder(cmd) => folder::folder(&client, cmd, cli.json).await,
        Command::Read(args) => read::read(&client, args, cli.json).await,
        Command::Attachment(args) => read::save_attachment(&client, args).await,
        Command::Search(args) => search::search(&client, args, cli.json).await,
        Command::Mark(args) => ops::mark(&client, args, cli.json).await,
        Command::Move(args) => ops::move_messages(&client, args, cli.json).await,
        Command::Archive(args) => ops::archive(&client, args, cli.json).await,
        Command::Remove(args) => ops::remove(&client, args, cli.json).await,
        Command::Label(args) => ops::label(&client, args, cli.json).await,
        Command::Ops { command } => {
            let command = command.unwrap_or(ops::OpsCommand::List);
            ops::ops(&client, command, cli.json).await
        }
        Command::Compose(args) => compose::compose(&client, args, cli.json).await,
        Command::Reply(args) => compose::reply(&client, args, cli.json).await,
        Command::Forward(args) => compose::forward(&client, args, cli.json).await,
        Command::Draft(cmd) => compose::draft(&client, cmd, cli.json).await,
        Command::Send { draft } => outbox::send(&client, DraftId(draft), cli.json).await,
        Command::Outbox { command } => {
            let command = command.unwrap_or(outbox::OutboxCommand::List);
            outbox::outbox(&client, command, cli.json).await
        }
        Command::Rules { command } => {
            let command = command.unwrap_or(rules::RulesCommand::List { account: None });
            rules::rules(&client, command, cli.json).await
        }
        Command::Block { address } => rules::block(&client, address, cli.json).await,
        Command::Unblock { address } => rules::unblock(&client, address, cli.json).await,
        Command::Blocked => rules::blocked(&client, cli.json).await,
        Command::Gc => gc::gc(&client, cli.json).await,
        Command::Backup(args) => backup::back_up(&client, args, config_dir, cli.json).await,
        Command::Restore(_) => unreachable!("handled before opening the engine"),
    }
}

/// Resolves on Ctrl-C or (on Unix) SIGTERM.
pub(crate) async fn interrupted() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %e, "can't wait for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "can't wait for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("interrupted; stopping");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_store_names_the_app_that_may_have_no_window() {
        let e = open_failed(catmail_core::Error::AlreadyRunning("/data".into()));
        assert!(format!("{e:#}").contains("keeps running after its window is closed"));
        // Preserve the underlying core error for `--json` and exit code mapping.
        assert!(e.downcast_ref::<catmail_core::Error>().is_some());
        let e = open_failed(catmail_core::Error::NoDataDir);
        assert!(!format!("{e:#}").contains("window"));
    }
}
