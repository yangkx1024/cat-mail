//! `catmail backup` and `catmail restore`: archive local state (and cached mail with
//! `--full`; see `docs/architecture/backup.md`). Backup runs through `MailClient`; restore
//! replaces the data directory before opening the engine. Both render terminal progress
//! and abort cleanly on Ctrl-C.

use std::future::Future;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use catmail_core::backup::{self, BackupOptions, Job, Progress, StagedRestore};
use catmail_core::{
    BackupManifest, BackupScope, Error, ExposeSecret, MailClient, MailClientBuilder, Restored,
    SecretString, display,
};
use clap::Args;

use crate::cmd::{confirmed, secret_line};
use crate::json::{self, JsonBackup, JsonRestored};
use crate::output::{self, errln, outln, printable};

#[derive(Args)]
pub(crate) struct Backup {
    /// Output file path, or a directory to create `catmail-<date>-<time>.catmailbackup`
    /// in (never overwrites)
    file: PathBuf,
    /// Include locally cached mail (produces a much larger archive; avoids re-downloading
    /// on restore)
    #[arg(long)]
    full: bool,
    /// Include account passwords, encrypted with a passphrase (asked twice; unrecoverable
    /// if forgotten)
    #[arg(long)]
    passwords: bool,
    /// Read the encryption passphrase from stdin instead of prompting
    #[arg(long, requires = "passwords")]
    passphrase_stdin: bool,
}

#[derive(Args)]
pub(crate) struct Restore {
    /// Backup file created by `catmail backup` or the desktop app
    file: PathBuf,
    /// Overwrite existing local accounts and data without prompting
    #[arg(long)]
    replace: bool,
    /// Verify the entire backup archive without modifying local data
    #[arg(long, conflicts_with = "replace")]
    check: bool,
    /// Read the decryption passphrase from stdin instead of prompting
    #[arg(long)]
    passphrase_stdin: bool,
}

impl Restore {
    /// True in `--check` mode: reads only the archive without touching local directories.
    pub(crate) fn only_checks(&self) -> bool {
        self.check
    }
}

const PASSPHRASE_STDIN: &str = "--passphrase-stdin";

/// Reads and confirms the encryption passphrase for a new backup (asked twice interactively
/// because a typo would permanently lock the archive).
fn new_passphrase(from_stdin: bool) -> Result<SecretString> {
    let passphrase = secret_line(from_stdin, "Passphrase: ", PASSPHRASE_STDIN)?;
    if !from_stdin {
        let again = secret_line(false, "Passphrase again: ", PASSPHRASE_STDIN)?;
        if passphrase.expose_secret() != again.expose_secret() {
            bail!("the two passphrases differ");
        }
    }
    if passphrase.expose_secret().is_empty() {
        bail!("the passphrase must not be empty");
    }
    Ok(passphrase)
}

/// Prompts for the passphrase and unlocks `file` if it is encrypted; returns `None` for
/// unencrypted archives.
async fn key_of(file: &Path, from_stdin: bool) -> Result<Option<backup::Key>> {
    let file = file.to_owned();
    let encrypted = {
        let file = file.clone();
        blocking(move || backup::is_encrypted(&file)).await?
    };
    if !encrypted {
        return Ok(None);
    }
    let passphrase = secret_line(from_stdin, "The backup's passphrase: ", PASSPHRASE_STDIN)?;
    let key = blocking(move || backup::unlock(&file, &passphrase)).await?;
    Ok(Some(key))
}

/// Resolves `file`, appending a timestamped filename when `file` is a directory.
fn destination(file: PathBuf) -> PathBuf {
    if !file.is_dir() {
        return file;
    }
    file.join(backup::file_name())
}

pub(crate) async fn back_up(
    client: &MailClient,
    args: Backup,
    config_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let file = destination(args.file);
    let passphrase = match args.passwords {
        true => Some(new_passphrase(args.passphrase_stdin)?),
        false => None,
    };
    let scope = match args.full {
        true => BackupScope::Full,
        false => BackupScope::Settings,
    };
    let options = BackupOptions {
        config_dir,
        replace: false,
        passphrase,
        scope,
    };
    let backing_up = |job| client.back_up(&file, options, job);
    let manifest = match followed("Backing up", backing_up).await {
        Err(Error::Cancelled) => bail!("interrupted: no backup was written"),
        made => made?,
    };
    if json {
        return json::print(&JsonBackup::new(&file, &manifest));
    }
    let size = std::fs::metadata(&file).map_or(0, |f| f.len());
    outln!(
        "Backed up to {} ({}): {}.",
        printable(&file.display().to_string()),
        display::size(size),
        contents(&manifest)
    )?;
    let mail = match scope {
        BackupScope::Settings => "No mail is in it (a sync brings it back), and no",
        BackupScope::Full => "The mail kept on this computer is in it, but no",
    };
    match (args.passwords, manifest.passwords) {
        (true, true) => outln!(
            "{mail} sign-in with a provider. The passwords are, encrypted with the \
             passphrase: restoring takes it, and nothing gets a forgotten one back."
        )?,
        (true, false) => outln!(
            "{mail} sign-in with a provider. No password either: the keyring has none for \
             these accounts. It is encrypted with the passphrase: restoring takes it, and \
             nothing gets a forgotten one back."
        )?,
        (false, _) => outln!(
            "{mail} password or sign-in: those stay in this computer's keyring \
             (`--passwords` takes the passwords along)."
        )?,
    }
    Ok(())
}

/// Replaces the data directory with the backup contents using `open` for store paths.
pub(crate) async fn restore(
    open: impl Fn() -> MailClientBuilder,
    args: Restore,
    config_dir: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    if args.only_checks() {
        return check(&args, json).await;
    }
    let file = args.file;
    let key = key_of(&file, args.passphrase_stdin).await?;
    // Validate the archive header before checking local state or prompting.
    let manifest = {
        let (file, key) = (file.clone(), key.clone());
        blocking(move || backup::inspect(&file, key.as_ref())).await?
    };
    if !args.replace {
        let here = here(&open).await?;
        if let Some(here) = here {
            errln!("This computer has {here}.");
            errln!("The backup has {}.", described(&manifest));
            if !io::stdin().is_terminal() {
                bail!("restoring would replace what this computer has; pass --replace to do so");
            }
            if !confirmed("Replace what this computer has with the backup? [y/N] ").await? {
                bail!("not restored");
            }
        }
    }
    let builder = open();
    let restoring =
        |job| tokio::task::spawn_blocking(move || builder.restore(&file, key.as_ref(), &job));
    let staged = followed("Restoring", restoring).await?;
    let staged = staged.map_err(|e| match e {
        Error::AlreadyRunning(_) => crate::open_failed(e),
        Error::Cancelled => anyhow::anyhow!("interrupted: nothing was restored"),
        e => e.into(),
    })?;
    let config = put_config_back(&staged, config_dir.as_deref())?;
    let restored = &staged.restored;
    if json {
        return json::print(&JsonRestored::new(restored, config));
    }
    outln!("Restored {}.", described(&restored.manifest))?;
    notes(restored, true)
}

/// Verifies the entire backup archive without reading or writing local data directories.
pub(crate) async fn check(args: &Restore, json: bool) -> Result<()> {
    let file = args.file.clone();
    let key = key_of(&file, args.passphrase_stdin).await?;
    let checking = |job| blocking(move || backup::check(&file, key.as_ref(), &job));
    let checked = followed("Checking", checking).await?;
    if json {
        return json::print(&JsonRestored::new(&checked, false));
    }
    outln!("The backup is whole: {}.", described(&checked.manifest))?;
    notes(&checked, false)
}

/// Summarizes existing local accounts that a restore would overwrite, or `None` if empty.
async fn here(open: &impl Fn() -> MailClientBuilder) -> Result<Option<String>> {
    let client = match open().open() {
        Ok(client) => client,
        Err(e @ Error::AlreadyRunning(_)) => return Err(crate::open_failed(e)),
        // Corrupt or newer-schema store: still user data worth warning before overwrite.
        Err(e) => {
            let e = e.to_string();
            let e = printable(&e);
            return Ok(Some(format!("a mail store that can't be opened ({e})")));
        }
    };
    let accounts = client.list_accounts().await?;
    // Wait for the client to release the lock before restore replaces the directory.
    let closed = client.closed();
    drop(client);
    closed.await;
    if accounts.is_empty() {
        return Ok(None);
    }
    let emails: Vec<_> = accounts.iter().map(|a| printable(&a.email)).collect();
    Ok(Some(format!(
        "{} ({}), with their rules, drafts and the mail kept here",
        count(accounts.len() as u64, "account", "accounts"),
        emails.join(", ")
    )))
}

/// Restores config-directory settings from `staged`; returns true if any were written.
fn put_config_back(staged: &StagedRestore, config_dir: Option<&Path>) -> Result<bool> {
    let Some(dir) = config_dir.filter(|_| staged.has_config()) else {
        return Ok(false);
    };
    staged.write_config(dir).with_context(|| {
        format!(
            "the mail store is restored, but not the settings in {}",
            dir.display()
        )
    })?;
    Ok(true)
}

/// Prints post-restore/post-check caveats (withheld outbox sends, missing blobs,
/// imported passwords).
fn notes(restored: &Restored, done: bool) -> Result<()> {
    let will = if done { "is" } else { "would be" };
    match restored.withheld {
        0 => {}
        n => outln!(
            "{} that waited to be sent {will} held back: the computer the backup was made on \
             may have sent {} since. `catmail outbox` lists {}.",
            count(n, "message", "messages"),
            if n == 1 { "it" } else { "them" },
            if n == 1 { "it" } else { "them" },
        )?,
    }
    let full = restored.manifest.scope == BackupScope::Full;
    match restored.missing_blobs {
        0 => {}
        n if full => outln!(
            "{} the backup's mail, drafts or outbox refer to {} not in it; what a server \
             has of them is fetched again.",
            count(n, "file", "files"),
            if n == 1 { "is" } else { "are" },
        )?,
        n => outln!(
            "{} the backup's drafts or outbox refer to {} not in it.",
            count(n, "file", "files"),
            if n == 1 { "is" } else { "are" },
        )?,
    }
    match restored.passwords {
        0 => {}
        n => outln!(
            "{} from the backup {will} in this computer's keyring.",
            count(n, "password", "passwords"),
        )?,
    }
    if done {
        let mail = match full {
            true => "The mail the backup kept is here, and `catmail sync` brings what came since.",
            false => "The mail comes back with `catmail sync`.",
        };
        outln!(
            "{mail} An account whose password this computer's keyring doesn't have says so \
             then, with the command that takes it."
        )?;
    }
    Ok(())
}

/// Formats e.g. `the backup of 2026-12-06 14:05 (catmail 0.1.3): 2 accounts (...), 3 rules`.
fn described(manifest: &BackupManifest) -> String {
    format!(
        "the backup of {} (catmail {}): {}",
        display::date(Some(manifest.created_at)),
        printable(&manifest.catmail),
        contents(manifest)
    )
}

fn contents(manifest: &BackupManifest) -> String {
    let counts = manifest.counts;
    let emails: Vec<_> = manifest
        .accounts
        .iter()
        .map(|a| printable(&a.email))
        .collect();
    let accounts = match emails.len() {
        0 => "no accounts".to_owned(),
        n => format!(
            "{} ({})",
            count(n as u64, "account", "accounts"),
            emails.join(", ")
        ),
    };
    let rest = [
        (counts.identities, "sending address", "sending addresses"),
        (counts.rules, "rule", "rules"),
        (counts.blocked_senders, "blocked sender", "blocked senders"),
        (counts.drafts, "draft", "drafts"),
        (
            counts.outbox,
            "message in the outbox",
            "messages in the outbox",
        ),
        // Non-zero only for `--full` backups.
        (counts.messages, "message", "messages"),
    ];
    let rest = rest.into_iter().filter(|(n, ..)| *n > 0);
    let mut parts = vec![accounts];
    parts.extend(rest.map(|(n, one, many)| count(n, one, many)));
    if manifest.passwords {
        parts.push("the passwords".to_owned());
    }
    parts.join(", ")
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Drives `work` while rendering a transient terminal progress line and forwarding Ctrl-C
/// cancellation to `job`.
async fn followed<T, W: Future<Output = T>>(doing: &str, work: impl FnOnce(Job) -> W) -> T {
    let job = Job::new();
    let work = work(job.clone());
    tokio::pin!(work);
    let interrupted = crate::interrupted();
    tokio::pin!(interrupted);
    let shows = io::stderr().is_terminal();
    let (mut seen, mut stopping) = (None, false);
    loop {
        tokio::select! {
            done = &mut work => {
                if seen.is_some() {
                    // Clear the transient progress line before printing final output.
                    output::prompt("\r\x1b[K");
                }
                return done;
            }
            now = job.progress_after(seen), if shows => {
                seen = now;
                if let Some(progress) = now {
                    output::prompt(&format!("\r\x1b[K{}", progress_line(doing, progress)));
                }
            }
            () = &mut interrupted, if !stopping => {
                stopping = true;
                job.cancel();
            }
        }
    }
}

/// Formats progress as e.g. `Backing up: 43% of 280.4 MB`.
fn progress_line(doing: &str, progress: Progress) -> String {
    let percent = (progress.fraction() * 100.0) as u32;
    format!("{doing}: {percent}% of {}", display::size(progress.total))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> catmail_core::Result<T> + Send + 'static,
) -> Result<T> {
    Ok(tokio::task::spawn_blocking(f).await??)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use catmail_core::test_support::{TestSecrets, client_builder};
    use catmail_testkit::{FakeImap, ServerState};

    use super::*;
    use crate::test_support::synced;

    fn restore_args(file: &Path, replace: bool, check: bool) -> Restore {
        Restore {
            file: file.to_owned(),
            replace,
            check,
            passphrase_stdin: false,
        }
    }

    fn backup_args(file: &Path) -> Backup {
        Backup {
            file: file.to_owned(),
            full: false,
            passwords: false,
            passphrase_stdin: false,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_backup_made_here_restores_elsewhere() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        std::fs::write(config.path().join("settings.json"), "{}").unwrap();
        let (client, _) = synced(&fake, &dir.path().join("data")).await;
        client
            .block_address("spam@bad.example".into())
            .await
            .unwrap();

        // Passing a directory auto-generates a timestamped filename.
        let args = backup_args(dir.path());
        back_up(&client, args, Some(config.path().to_owned()), false)
            .await
            .unwrap();
        // Verify the generated filename uses the backup extension and timestamp prefix.
        let made = std::fs::read_dir(dir.path()).unwrap().filter_map(|entry| {
            let path = entry.unwrap().path();
            (path.extension()? == backup::EXTENSION).then_some(path)
        });
        let made: Vec<PathBuf> = made.collect();
        assert_eq!(made.len(), 1, "one backup in the directory: {made:?}");
        let file = made[0].clone();
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("catmail-20"), "{name}");
        let manifest = backup::inspect(&file, None).unwrap();
        assert_eq!(
            contents(&manifest),
            "1 account (alice@example.com), 1 sending address, 1 blocked sender"
        );
        // Never overwrite an existing backup file.
        let again = backup_args(&file);
        let err = back_up(&client, again, None, false).await.unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");

        // On an empty store: no prompt, and config-dir settings are restored too.
        let other = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let open = || client_builder(&other.path().join("data"), secrets.clone());
        let settings = other.path().join("config");
        let args = restore_args(&file, false, false);
        restore(open, args, Some(settings.clone()), false)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(settings.join("settings.json")).unwrap(),
            "{}"
        );
        let restored = open().open().unwrap();
        let blocked = restored.blocked_senders().await.unwrap();
        assert_eq!(blocked[0].address, "spam@bad.example");
        let closed = restored.closed();
        drop(restored);
        closed.await;

        // Non-empty store requires `--replace` when stdin is not a terminal.
        let err = restore(open, restore_args(&file, false, false), None, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("--replace"), "{err}");
        restore(open, restore_args(&file, true, false), None, false)
            .await
            .unwrap();
        // `--check` validates intact backups and rejects invalid files without changes.
        restore(open, restore_args(&file, false, true), None, false)
            .await
            .unwrap();
        let not = dir.path().join("not.catmailbackup");
        std::fs::write(&not, "some text, not a backup at all").unwrap();
        for check in [true, false] {
            let err = restore(open, restore_args(&not, false, check), None, false)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("not a catmail backup"), "{err}");
        }
        assert_eq!(
            open().open().unwrap().list_accounts().await.unwrap().len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_backup_takes_the_mail_kept_here_along() {
        let mut state = ServerState::new("alice", "pw");
        state.inbox().append_simple("hello");
        let fake = FakeImap::start(state).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = synced(&fake, &dir.path().join("data")).await;
        let file = dir.path().join("full.catmailbackup");
        let args = Backup {
            full: true,
            ..backup_args(&file)
        };
        back_up(&client, args, None, false).await.unwrap();
        let manifest = backup::inspect(&file, None).unwrap();
        assert_eq!(manifest.scope, BackupScope::Full);
        assert_eq!(
            contents(&manifest),
            "1 account (alice@example.com), 1 sending address, 1 message"
        );

        // Cached messages are present immediately after restore, before any sync.
        let other = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let open = || client_builder(&other.path().join("data"), secrets.clone());
        restore(open, restore_args(&file, false, false), None, false)
            .await
            .unwrap();
        let restored = open().open().unwrap();
        let account = restored.list_accounts().await.unwrap()[0].id;
        let inbox = restored.find_folder(account, "INBOX").await.unwrap();
        assert_eq!(inbox.unwrap().total_count, 1);
    }

    #[test]
    fn the_progress_is_a_share_of_what_there_is_to_read() {
        let progress = Progress {
            done: 3 << 20,
            total: 4 << 20,
        };
        assert_eq!(
            progress_line("Backing up", progress),
            "Backing up: 75% of 4.0 MB"
        );
    }

    #[test]
    fn a_restore_tells_what_was_held_back() {
        let counts = |outbox| catmail_core::BackupCounts {
            identities: 2,
            rules: 3,
            outbox,
            ..Default::default()
        };
        let manifest = BackupManifest {
            format: 1,
            created_at: 0,
            catmail: "0.1.3".into(),
            commit: None,
            schema: 2,
            scope: catmail_core::BackupScope::Settings,
            passwords: false,
            accounts: Vec::new(),
            counts: counts(1),
        };
        assert_eq!(
            contents(&manifest),
            "no accounts, 2 sending addresses, 3 rules, 1 message in the outbox"
        );
        assert!(described(&manifest).contains("(catmail 0.1.3): no accounts"));
        let with = BackupManifest {
            passwords: true,
            counts: counts(0),
            ..manifest
        };
        assert_eq!(
            contents(&with),
            "no accounts, 2 sending addresses, 3 rules, the passwords"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_encrypted_backup_is_not_read_without_its_passphrase() {
        let fake = FakeImap::start(ServerState::new("alice", "pw")).await;
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = synced(&fake, &dir.path().join("data")).await;
        let file = dir.path().join("sealed.catmailbackup");
        let options = BackupOptions {
            passphrase: Some("correct horse".into()),
            ..Default::default()
        };
        client.back_up(&file, options, Job::new()).await.unwrap();

        // Test stdin is non-interactive, so encrypted backups require `--passphrase-stdin`.
        let other = tempfile::tempdir().unwrap();
        let secrets = Arc::new(TestSecrets::default());
        let open = || client_builder(&other.path().join("data"), secrets.clone());
        for check in [true, false] {
            let err = restore(open, restore_args(&file, false, check), None, false)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("--passphrase-stdin"), "{err}");
        }
        assert!(secrets.values().is_empty());
        // Same requirement when creating an encrypted backup.
        let err = new_passphrase(false).unwrap_err();
        assert!(err.to_string().contains("--passphrase-stdin"), "{err}");
    }
}
