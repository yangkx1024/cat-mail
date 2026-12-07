//! Backing up and restoring a data directory, against the fake IMAP and SMTP servers.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::common::{Env, addr, env};
use catmail_core::backup::{self, BackupOptions, Job};
use catmail_core::test_support::{TestSecrets, client_builder, local_server};
use catmail_core::{
    BackupManifest, BackupScope, DraftBody, DraftContent, Error, ErrorKind, Flags, ListQuery,
    MailClient, NewFile, NewIdentity, OutboxStatus, RuleSpec, SecretStore, SecretString, Verify,
};
use catmail_testkit::{FakeMailbox, ServerState};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

fn state() -> ServerState {
    let mut state = ServerState::new("alice", "pw");
    state.inbox().append_simple("hello");
    state
        .mailboxes
        .push(FakeMailbox::new("Sent").with_attribute("\\Sent"));
    state.mailboxes.push(FakeMailbox::new("Shopping"));
    state
}

fn to_bob(subject: &str) -> DraftContent {
    DraftContent {
        subject: subject.into(),
        to: vec![addr("bob@example.com")],
        body: DraftBody::plain("hi"),
        ..Default::default()
    }
}

/// What a user made that no server has: a rule into Shopping, a blocked sender, a
/// sending address with a login of its own, a draft with a file, and a message waiting
/// to be sent.
async fn settled(env: &Env) {
    let c = &env.client;
    c.sync_account(env.account).await.unwrap();
    let shopping = c.find_folder(env.account, "Shopping").await.unwrap();
    let mut rule = RuleSpec {
        name: "Shops".into(),
        ..Default::default()
    };
    rule.criteria.from = "shop.example".into();
    rule.actions.folder = Some(shopping.unwrap().id);
    c.create_rule(env.account, rule).await.unwrap();
    c.block_address("spam@bad.example".into()).await.unwrap();
    let news = NewIdentity {
        email: "news@example.org".into(),
        display_name: Some("News".into()),
        username: "news".into(),
        smtp: local_server(env.smtp.port()),
    };
    c.add_identity(env.account, news, "news-pw".into(), Verify::Skip)
        .await
        .unwrap();
    let file = NewFile::Content {
        name: "notes.txt".into(),
        content: "the notes".into(),
    };
    c.create_draft(env.account, None, to_bob("a draft"), vec![file])
        .await
        .unwrap();
    let queued = c
        .create_draft(env.account, None, to_bob("waiting"), Vec::new())
        .await
        .unwrap();
    c.send_draft(queued.id).await.unwrap();
}

async fn back_up(env: &Env, config_dir: Option<&Path>) -> (PathBuf, BackupManifest) {
    let file = env.dir.path().join("made.catmailbackup");
    let options = BackupOptions {
        config_dir: config_dir.map(Path::to_owned),
        ..Default::default()
    };
    let manifest = env
        .client
        .back_up(&file, options, Job::new())
        .await
        .unwrap();
    (file, manifest)
}

fn passphrase() -> SecretString {
    "correct horse".into()
}

/// What [`passphrase`] opens `file` with.
fn key(file: &Path) -> backup::Key {
    backup::unlock(file, &passphrase()).unwrap()
}

/// A backup with the passwords in it, encrypted with [`passphrase`].
async fn back_up_with_passwords(env: &Env) -> (PathBuf, BackupManifest) {
    let file = env.dir.path().join("sealed.catmailbackup");
    let options = BackupOptions {
        passphrase: Some(passphrase()),
        ..Default::default()
    };
    let manifest = env
        .client
        .back_up(&file, options, Job::new())
        .await
        .unwrap();
    (file, manifest)
}

/// The file's entries, in order, with their contents.
fn entries(file: &Path) -> Vec<(String, Vec<u8>)> {
    let mut archive = tar::Archive::new(GzDecoder::new(fs::File::open(file).unwrap()));
    let entries = archive.entries().unwrap();
    entries
        .map(|entry| {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().to_str().unwrap().to_owned();
            let mut contents = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut contents).unwrap();
            (name, contents)
        })
        .collect()
}

/// A backup file of these entries.
fn pack(file: &Path, entries: &[(String, Vec<u8>)]) {
    let out = fs::File::create(file).unwrap();
    let mut tar = tar::Builder::new(GzEncoder::new(out, Compression::default()));
    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o600);
        // Written as is: `append_data` refuses the names a test wants refused.
        let field = &mut header.as_old_mut().name;
        field[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        tar.append(&header, contents.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
}

/// Every file under `dir`, with its size, sorted: to tell that nothing changed.
fn listing(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for file in fs::read_dir(&dir).unwrap() {
            let file = file.unwrap();
            if file.file_type().unwrap().is_dir() {
                dirs.push(file.path());
            } else {
                found.push((file.path(), file.metadata().unwrap().len()));
            }
        }
    }
    found.sort();
    found
}

async fn close(client: MailClient) {
    let closed = client.closed();
    client.shut_down();
    closed.await;
}

/// A client on a new data directory with a keyring of its own: another computer.
fn elsewhere() -> (tempfile::TempDir, Arc<TestSecrets>) {
    (tempfile::tempdir().unwrap(), Arc::default())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_restored_elsewhere_has_what_no_server_has() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, manifest) = back_up(&env, None).await;

    assert_eq!(manifest.scope, BackupScope::Settings);
    assert!(!manifest.passwords);
    let accounts: Vec<_> = manifest.accounts.iter().map(|a| &*a.email).collect();
    assert_eq!(accounts, ["alice@example.com"]);
    assert_eq!(manifest.accounts[0].auth, "password");
    let counts = manifest.counts;
    assert_eq!(
        (counts.identities, counts.rules, counts.blocked_senders),
        (2, 1, 1)
    );
    assert_eq!((counts.drafts, counts.outbox), (2, 1));
    assert_eq!(counts.blobs, 2, "the draft's file and the message to send");
    assert_eq!(backup::inspect(&file, None).unwrap(), manifest);
    // No password in it, under any name.
    for (name, contents) in entries(&file) {
        let text = String::from_utf8_lossy(&contents);
        assert!(!text.contains("news-pw"), "{name} holds a password");
    }

    let (dir, secrets) = elsewhere();
    let staged = client_builder(dir.path(), secrets.clone())
        .restore(&file, None, &Job::new())
        .unwrap();
    assert_eq!(staged.restored.manifest, manifest);
    assert_eq!(
        (staged.restored.withheld, staged.restored.missing_blobs),
        (1, 0)
    );
    assert!(!staged.has_config());

    let c = client_builder(dir.path(), secrets.clone()).open().unwrap();
    let account = c.list_accounts().await.unwrap().remove(0);
    assert_eq!(
        (account.id, &*account.email),
        (env.account, "alice@example.com")
    );
    let identities = c.list_identities(account.id).await.unwrap();
    let emails: Vec<_> = identities.iter().map(|i| &*i.email).collect();
    assert_eq!(emails, ["alice@example.com", "news@example.org"]);
    let rules = c.rules(None).await.unwrap();
    assert_eq!(rules.len(), 1);
    // The folder it files into is the one it was, though nothing is synced yet.
    let shopping = c
        .find_folder(account.id, "Shopping")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rules[0].spec.actions.folder, Some(shopping.id));
    assert!(!rules[0].folder_lost);
    let blocked = c.blocked_senders().await.unwrap();
    assert_eq!(blocked[0].address, "spam@bad.example");
    let drafts = c.list_drafts(account.id).await.unwrap();
    let draft = drafts.iter().find(|d| d.subject == "a draft").unwrap();
    let draft = c.get_draft(draft.id).await.unwrap().unwrap();
    assert_eq!(draft.attachments[0].filename, "notes.txt");

    // The message that waited is held back: the other computer may have sent it.
    let outbox = c.list_outbox(None).await.unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].status, OutboxStatus::Unknown);
    let why = outbox[0].last_error.as_deref().unwrap();
    assert!(why.contains("restored from a backup"), "{why}");
    let flushed = c.flush_outbox(account.id).await.unwrap();
    assert!(flushed.entries.is_empty(), "{flushed:?}");
    assert!(env.smtp.state().received.is_empty());

    // No mail came along, and no password: the keyring here has none.
    assert_eq!(c.list_folders(account.id).await.unwrap()[0].total_count, 0);
    assert!(secrets.values().is_empty());
    let err = c.sync_account(account.id).await.unwrap_err();
    assert!(matches!(err, Error::NoPassword(_)), "{err:?}");
    c.set_account_password(account.id, "pw".into(), Verify::Login)
        .await
        .unwrap();
    c.sync_account(account.id).await.unwrap();
    let inbox = c.find_folder(account.id, "INBOX").await.unwrap().unwrap();
    assert_eq!(
        inbox.total_count, 1,
        "the mail is the server's to bring back"
    );
    // The draft's file came along: it goes out with the draft.
    c.send_draft(draft.id).await.unwrap();
    c.flush_outbox(account.id).await.unwrap();
    let smtp = env.smtp.state();
    assert_eq!(smtp.received.len(), 1, "and what was held back stays held");
    let sent = String::from_utf8_lossy(&smtp.received[0].data);
    assert!(sent.contains("notes.txt"), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_backup_brings_the_mail_kept_here_and_a_sync_catches_up() {
    let env = env(state()).await;
    settled(&env).await;
    // Mail kept here: a message with its source, read since, which the server hasn't
    // heard of yet.
    let hello = env.id_of("INBOX", "hello").await;
    let source = env.client.raw_message(hello).await.unwrap();
    let seen = env
        .client
        .set_flags(vec![hello], Flags::SEEN, Flags::empty());
    seen.await.unwrap();

    let file = env.dir.path().join("full.catmailbackup");
    let job = Job::new();
    let options = BackupOptions {
        scope: BackupScope::Full,
        ..Default::default()
    };
    let made = env.client.back_up(&file, options, job.clone());
    let manifest = made.await.unwrap();
    assert_eq!(manifest.scope, BackupScope::Full);
    assert_eq!(manifest.counts.messages, 1);
    assert_eq!(manifest.counts.rules, 1);
    assert_eq!(backup::inspect(&file, None).unwrap(), manifest);
    // Followed to its end: the database and every file were read.
    let end = job.progress().unwrap();
    assert_eq!(end.done, end.total);
    let entries = entries(&file);
    let size = |name: &str| -> u64 {
        let named = entries.iter().filter(|(entry, _)| entry.starts_with(name));
        named.map(|(_, contents)| contents.len() as u64).sum()
    };
    assert_eq!(end.total, size("catmail.db") + size("blobs/"));
    assert!(manifest.counts.blobs > 2, "the message's source too");
    assert!(entries.iter().any(|(_, contents)| *contents == source));

    // Since then: one more arrived.
    env.fake.state().inbox().append_simple("later");

    let (dir, secrets) = elsewhere();
    let job = Job::new();
    let staged = client_builder(dir.path(), secrets.clone())
        .restore(&file, None, &job)
        .unwrap();
    assert_eq!(staged.restored.manifest, manifest);
    assert_eq!(staged.restored.missing_blobs, 0);
    let read = job.progress().unwrap();
    assert_eq!(read.done, fs::metadata(&file).unwrap().len());
    assert_eq!(read.done, read.total);

    // The mail is there before any server is asked: the list, the source, the search.
    let asked = env.fake.state().log.len();
    let c = client_builder(dir.path(), secrets.clone()).open().unwrap();
    let account = c.list_accounts().await.unwrap().remove(0).id;
    let inbox = c.find_folder(account, "INBOX").await.unwrap().unwrap();
    assert_eq!((inbox.total_count, inbox.unread_count), (1, 0));
    let list = c.list_messages(inbox.id, ListQuery::new(100)).await;
    let list = list.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].subject.as_deref(), Some("hello"));
    assert!(list[0].flags.contains(Flags::SEEN));
    assert_eq!(c.raw_message(list[0].id).await.unwrap(), source);
    // What hadn't reached the server still waits to.
    assert_eq!(c.list_pending(None).await.unwrap().len(), 1);
    assert_eq!(env.fake.state().log.len(), asked, "nothing was fetched");

    // The password stayed behind, as with any backup without a passphrase.
    c.set_account_password(account, "pw".into(), Verify::Login)
        .await
        .unwrap();
    c.sync_account(account).await.unwrap();
    let list = c.list_messages(inbox.id, ListQuery::new(100)).await;
    let mut subjects: Vec<_> = list.unwrap().into_iter().map(|m| m.subject).collect();
    subjects.sort();
    assert_eq!(subjects, [Some("hello".into()), Some("later".into())]);
    // And the server heard of what waited: a sync starts with that.
    assert!(c.list_pending(None).await.unwrap().is_empty());
    let mut state = env.fake.state();
    let flags = &state.inbox().messages[0].flags;
    assert_eq!(*flags, ["\\Seen"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_or_a_restore_stopped_leaves_nothing_behind() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let stopped = || {
        let job = Job::new();
        job.cancel();
        job
    };

    for scope in [BackupScope::Settings, BackupScope::Full] {
        let dest = env.dir.path().join("stopped.catmailbackup");
        let options = BackupOptions {
            scope,
            ..Default::default()
        };
        let err = env
            .client
            .back_up(&dest, options, stopped())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
    }
    let before = listing(env.dir.path());
    assert!(!before.iter().any(|(file, _)| {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        name.contains("stopped") || name.starts_with(".catmail-backup-")
    }));
    let snapshots = fs::read_dir(env.dir.path().join("backup.tmp")).unwrap();
    assert_eq!(snapshots.count(), 0);

    let staged = env.client.stage_restore(&file, None, stopped()).await;
    assert!(matches!(staged, Err(Error::Cancelled)), "{staged:?}");
    let checked = backup::check(&file, None, &stopped());
    assert!(matches!(checked, Err(Error::Cancelled)), "{checked:?}");
    assert_eq!(listing(env.dir.path()), before);
    // And nothing is put in place by the next engine.
    let (dir, secrets) = elsewhere();
    let restored = client_builder(dir.path(), secrets.clone()).restore(&file, None, &stopped());
    assert!(matches!(restored, Err(Error::Cancelled)), "{restored:?}");
    let c = client_builder(dir.path(), secrets).open().unwrap();
    assert!(!c.restored());
    assert!(c.list_accounts().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_staged_by_a_running_engine_takes_over_when_it_next_opens() {
    let mut env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;

    // Since the backup: a rule deleted by mistake, and another account.
    let c = env.client.clone();
    let rule = c.rules(None).await.unwrap().remove(0);
    c.delete_rule(rule.id).await.unwrap();
    let (_other, other) = env
        .add_fake_account(ServerState::new("carol", "pw"), "carol@example.com")
        .await;
    let key = |email: &str| -> String {
        env.query(&format!(
            "SELECT secret_key FROM accounts WHERE email = '{email}'"
        ))
    };
    let (alice, carol) = (key("alice@example.com"), key("carol@example.com"));

    let staged = c.stage_restore(&file, None, Job::new()).await.unwrap();
    assert_eq!(staged.restored.withheld, 1);
    // Nothing has changed yet.
    assert!(c.rules(None).await.unwrap().is_empty());
    assert_eq!(c.list_accounts().await.unwrap().len(), 2);
    drop(c);

    env.reopen(|b| b).await;
    let c = &env.client;
    assert!(c.restored());
    assert_eq!(c.rules(None).await.unwrap().len(), 1, "the rule is back");
    let accounts = c.list_accounts().await.unwrap();
    assert_eq!(accounts.len(), 1);
    assert!(c.get_account(other).await.unwrap().is_none());
    // On the computer it was made on, the keyring still has what the rows name; what
    // only the replaced data named is gone from it.
    assert_eq!(env.secrets.value(&alice).as_deref(), Some("pw"));
    assert_eq!(env.secrets.value(&carol), None);
    c.sync_account(env.account).await.unwrap();
    assert!(!env.dir.path().join("restore").exists());
    // Opening again finds nothing more to do.
    env.reopen(|b| b).await;
    assert!(!env.client.restored());
    assert_eq!(env.client.rules(None).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_staged_restore_given_up_on_is_deleted() {
    let mut env = env(state()).await;
    settled(&env).await;
    let restore = env.dir.path().join("restore");
    fs::create_dir_all(restore.join("blobs")).unwrap();
    fs::write(restore.join("catmail.db"), b"half of one").unwrap();
    fs::create_dir_all(env.dir.path().join("backup.tmp/left")).unwrap();

    env.reopen(|b| b).await;
    assert!(!restore.exists());
    assert!(!env.dir.path().join("backup.tmp").exists());
    assert_eq!(env.client.rules(None).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_config_directorys_files_go_along_and_come_back() {
    let env = env(state()).await;
    let config = tempfile::tempdir().unwrap();
    let write = |name: &str, contents: &str| {
        let path = config.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    };
    write("settings.json", "{\"theme\":\"Nord\"}");
    write("mcp-tokens.json", "[]");
    write("themes/Nord.json", "{}");
    write("themes/notes.txt", "not a theme");
    write("settings.json.bad", "{");
    write("gui.sock", "");
    let (file, _) = back_up(&env, Some(config.path())).await;
    let names: Vec<_> = entries(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "manifest.json",
            "config/settings.json",
            "config/mcp-tokens.json",
            "config/themes/Nord.json",
            "catmail.db",
        ]
    );

    let (dir, secrets) = elsewhere();
    let staged = client_builder(dir.path(), secrets)
        .restore(&file, None, &Job::new())
        .unwrap();
    assert!(staged.has_config());
    let restored = tempfile::tempdir().unwrap();
    // What is there and not in the backup stays; what is in it is replaced.
    fs::write(restored.path().join("settings.json"), "{}").unwrap();
    fs::write(restored.path().join("other.json"), "kept").unwrap();
    staged.write_config(restored.path()).unwrap();
    let read = |name: &str| fs::read_to_string(restored.path().join(name)).unwrap();
    assert_eq!(read("settings.json"), "{\"theme\":\"Nord\"}");
    assert_eq!(read("mcp-tokens.json"), "[]");
    assert_eq!(read("themes/Nord.json"), "{}");
    assert_eq!(read("other.json"), "kept");
    assert_eq!(listing(restored.path()).len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_never_replaces_a_file_unless_told_to() {
    let env = env(state()).await;
    let file = env.dir.path().join("taken.catmailbackup");
    fs::write(&file, b"mine").unwrap();
    let err = env
        .client
        .back_up(&file, BackupOptions::default(), Job::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AlreadyExists(_)), "{err:?}");
    assert_eq!(fs::read(&file).unwrap(), b"mine");
    // Nothing left beside it either.
    assert_eq!(
        fs::read_dir(env.dir.path().join("backup.tmp")).map_or(0, Iterator::count),
        0
    );

    let replace = BackupOptions {
        replace: true,
        ..Default::default()
    };
    env.client
        .back_up(&file, replace, Job::new())
        .await
        .unwrap();
    backup::inspect(&file, None).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

/// Restoring `file` over `env`'s data fails so, and leaves all of it as it was.
async fn refused(env: &Env, file: &Path, why: &str) {
    let before = listing(env.dir.path());
    let err = env
        .client
        .stage_restore(file, None, Job::new())
        .await
        .unwrap_err();
    let known = matches!(err, Error::Backup(_) | Error::PassphraseNeeded);
    assert!(known, "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert!(err.to_string().contains(why), "{err}");
    assert_eq!(listing(env.dir.path()), before);
    let err = backup::check(file, None, &Job::new()).unwrap_err();
    assert!(err.to_string().contains(why), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_restored_changes_nothing() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let whole = entries(&file);
    let bad = env.dir.path().join("bad.catmailbackup");
    backup::check(&file, None, &Job::new()).unwrap();

    fs::write(&bad, b"just some text, long enough to be read").unwrap();
    refused(&env, &bad, "not a catmail backup").await;
    fs::write(&bad, b"age-encryption.org/v1\n-> scrypt").unwrap();
    refused(&env, &bad, "encrypted").await;

    // Cut short, at the end and in the middle.
    let bytes = fs::read(&file).unwrap();
    for len in [bytes.len() - 1, bytes.len() / 2] {
        fs::write(&bad, &bytes[..len]).unwrap();
        refused(&env, &bad, "damaged or cut short").await;
    }

    // Not a backup's first entry.
    pack(&bad, &whole[1..]);
    refused(&env, &bad, "not a catmail backup").await;
    // No database.
    let without: Vec<_> = whole
        .iter()
        .filter(|(name, _)| name != "catmail.db")
        .cloned()
        .collect();
    pack(&bad, &without);
    refused(&env, &bad, "no database").await;

    // A blob that isn't what its name says.
    let mut changed = whole.clone();
    let blob = changed.iter_mut().find(|(n, _)| n.starts_with("blobs/"));
    blob.unwrap().1.push(b'!');
    pack(&bad, &changed);
    refused(&env, &bad, "isn't what it was").await;

    // A database that isn't one.
    let mut changed = whole.clone();
    let database = changed.iter_mut().find(|(n, _)| n == "catmail.db");
    database.unwrap().1 = b"not a database".to_vec();
    pack(&bad, &changed);
    refused(&env, &bad, "database can't be used").await;

    // An empty file where the database is: opened, it would be a new database with
    // nothing in it, and pass for a backup of nothing.
    let mut changed = whole.clone();
    let database = changed.iter_mut().find(|(n, _)| n == "catmail.db");
    database.unwrap().1 = Vec::new();
    pack(&bad, &changed);
    refused(&env, &bad, "its database is at schema 0").await;

    // From a later catmail, by its manifest.
    let mut manifest: serde_json::Value = serde_json::from_slice(&whole[0].1).unwrap();
    // A database that isn't the one the manifest tells of.
    let mut earlier = manifest.clone();
    earlier["schema"] = 1.into();
    let mut changed = whole.clone();
    changed[0].1 = serde_json::to_vec(&earlier).unwrap();
    pack(&bad, &changed);
    refused(&env, &bad, "not 1 as it says").await;
    for (field, why) in [("schema", "newer catmail"), ("format", "newer catmail")] {
        let mut later = manifest.clone();
        later[field] = 99.into();
        let mut changed = whole.clone();
        changed[0].1 = serde_json::to_vec(&later).unwrap();
        pack(&bad, &changed);
        refused(&env, &bad, why).await;
    }
    // What a later catmail added is skipped.
    manifest["something_new"] = true.into();
    let mut changed = whole.clone();
    changed[0].1 = serde_json::to_vec(&manifest).unwrap();
    changed.push(("secrets.json".into(), b"{}".to_vec()));
    pack(&bad, &changed);
    backup::check(&bad, None, &Job::new()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn names_that_point_out_of_the_backup_are_never_followed() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let mut changed = entries(&file);
    for name in [
        "../escaped",
        "blobs/../escaped",
        "config/../escaped",
        "config/themes/../../escaped",
        "/tmp/escaped",
    ] {
        changed.push((name.into(), b"escaped".to_vec()));
    }
    let bad = env.dir.path().join("bad.catmailbackup");
    pack(&bad, &changed);

    let (dir, secrets) = elsewhere();
    let parent = tempfile::tempdir().unwrap();
    let data = parent.path().join("data");
    let staged = client_builder(&data, secrets)
        .restore(&bad, None, &Job::new())
        .unwrap();
    let config = parent.path().join("config");
    staged.write_config(&config).unwrap();
    let escaped = listing(parent.path())
        .into_iter()
        .any(|(path, _)| path.ends_with("escaped"));
    assert!(!escaped);
    assert!(!config.exists(), "the backup carried no config file");
    drop(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_restores_over_a_database_that_cannot_be_opened() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let Env {
        client,
        secrets,
        dir,
        ..
    } = env;
    close(client).await;
    // As a later catmail left it.
    rusqlite::Connection::open(dir.path().join("catmail.db"))
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let err = client_builder(dir.path(), secrets.clone()).open().err();
    assert!(err.is_some(), "this catmail can't open it");

    client_builder(dir.path(), secrets.clone())
        .restore(&file, None, &Job::new())
        .unwrap();
    let c = client_builder(dir.path(), secrets.clone()).open().unwrap();
    assert_eq!(c.rules(None).await.unwrap().len(), 1);
    // The keyring entries couldn't be told apart, so all of them stayed. Nor could
    // what they were stored for: the backup's rows don't use them, and the login is
    // asked for again.
    assert_eq!(secrets.values().len(), 2);
    let account = c.list_accounts().await.unwrap().remove(0);
    let err = c.sync_account(account.id).await.unwrap_err();
    assert!(matches!(err, Error::NoPassword(_)), "{err:?}");
    // Put in place by the restore itself: the engine opened after it did nothing more.
    assert!(!c.restored());
}

/// The backup `file` with `change` made to its database, as `to`.
fn with_database_changed(file: &Path, to: &Path, change: &str) {
    let mut changed = entries(file);
    let database = changed.iter_mut().find(|(n, _)| n == "catmail.db").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catmail.db");
    fs::write(&path, &database.1).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(change).unwrap();
    conn.close().unwrap();
    database.1 = fs::read(&path).unwrap();
    pack(to, &changed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_sends_no_login_kept_here_to_a_server_it_was_not_stored_for() {
    let mut env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let key = |env: &Env, table: &str| -> String {
        env.query(&format!(
            "SELECT secret_key FROM {table} WHERE secret_key IS NOT NULL"
        ))
    };
    let (alice, news) = (key(&env, "accounts"), key(&env, "identities"));

    // The backup, made to send the account's password to another IMAP server: it names
    // the keyring entry and the server both, and the account's address is all the user
    // is shown.
    let changed = env.dir.path().join("changed.catmailbackup");
    with_database_changed(
        &file,
        &changed,
        "UPDATE accounts SET imap_host = 'imap.elsewhere.example'",
    );
    env.client
        .stage_restore(&changed, None, Job::new())
        .await
        .unwrap();
    env.reopen(|b| b).await;
    let c = &env.client;
    assert!(c.restored());

    // The row has an entry of its own, which holds nothing: the password is asked for
    // again, and nothing is sent anywhere meanwhile.
    assert_ne!(key(&env, "accounts"), alice);
    let err = c.sync_account(env.account).await.unwrap_err();
    assert!(matches!(err, Error::NoPassword(_)), "{err:?}");
    // What this computer kept for the server it knew is gone with the row that named it.
    assert_eq!(env.secrets.value(&alice), None);
    // The sending address's own login is as this computer has it, and stays.
    assert_eq!(key(&env, "identities"), news);
    assert_eq!(env.secrets.value(&news).as_deref(), Some("news-pw"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frontend_whose_engine_cannot_open_stages_a_backup_for_the_next() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let Env {
        client,
        secrets,
        dir,
        ..
    } = env;
    close(client).await;
    fs::write(dir.path().join("catmail.db"), "no database at all").unwrap();
    let failing = client_builder(dir.path(), secrets.clone());
    // Asked for before the opening takes the builder.
    let restorer = failing.restorer();
    assert!(failing.open().is_err());

    // A file that can't be restored leaves what is there, to try another.
    let not = dir.path().join("not.catmailbackup");
    fs::write(&not, "some text").unwrap();
    let before = listing(dir.path());
    let err = restorer
        .restorer()
        .stage_restore(&not, None, &Job::new())
        .unwrap_err();
    assert!(matches!(err, Error::Backup(_)), "{err:?}");
    assert_eq!(listing(dir.path()), before);

    restorer
        .restorer()
        .stage_restore(&file, None, &Job::new())
        .unwrap();
    // Only staged: the database is still the one that can't be opened.
    let database = fs::read(dir.path().join("catmail.db")).unwrap();
    assert_eq!(database, b"no database at all");
    let c = restorer.open().unwrap();
    assert!(c.restored());
    assert_eq!(c.rules(None).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_from_the_first_schema_is_migrated_as_it_is_restored() {
    // As a catmail before rules made it: only the first migration.
    let made = tempfile::tempdir().unwrap();
    let database = made.path().join("catmail.db");
    {
        let conn = rusqlite::Connection::open(&database).unwrap();
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .unwrap();
        conn.execute_batch(include_str!(
            "../../../catmail-store/migrations/0001_init.sql"
        ))
        .unwrap();
        conn.execute_batch(
            "INSERT INTO accounts (email, username, imap_host, imap_port, imap_security,
                                   secret_key)
             VALUES ('old@example.com', 'old', 'imap.example.com', 993, 'tls', 'account:old');
             INSERT INTO identities (account_id, email, username, smtp_host, smtp_port,
                                     smtp_security, is_default)
             VALUES (1, 'old@example.com', 'old', 'smtp.example.com', 465, 'tls', 1);
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let manifest = serde_json::json!({
        "format": 1,
        "created_at": 1_700_000_000,
        "catmail": "0.1.0",
        "schema": 1,
        "scope": "settings",
        "accounts": [{"email": "old@example.com", "auth": "password"}],
        "counts": {"identities": 1, "rules": 0, "blocked_senders": 0, "drafts": 0, "outbox": 0},
    });
    let file = made.path().join("old.catmailbackup");
    pack(
        &file,
        &[
            (
                "manifest.json".into(),
                serde_json::to_vec(&manifest).unwrap(),
            ),
            ("catmail.db".into(), fs::read(&database).unwrap()),
        ],
    );
    let read = backup::inspect(&file, None).unwrap();
    assert_eq!((read.schema, read.commit, read.passwords), (1, None, false));

    let (dir, secrets) = elsewhere();
    client_builder(dir.path(), secrets.clone())
        .restore(&file, None, &Job::new())
        .unwrap();
    let c = client_builder(dir.path(), secrets).open().unwrap();
    assert_eq!(c.list_accounts().await.unwrap()[0].email, "old@example.com");
    // What the later migration added is there to use.
    assert!(c.block_address("spam@bad.example".into()).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_lost_before_the_backup_is_told_of_when_restoring() {
    let env = env(state()).await;
    settled(&env).await;
    // A file, gone from disk, that a draft still names: the backup is made without it,
    // and restoring says so.
    let hash: String = env.query("SELECT blob_hash FROM draft_attachments");
    let (prefix, rest) = hash.split_at(2);
    fs::remove_file(env.dir.path().join("blobs").join(prefix).join(rest)).unwrap();

    let (file, manifest) = back_up(&env, None).await;
    assert_eq!(manifest.counts.blobs, 1);
    let restored = backup::check(&file, None, &Job::new()).unwrap();
    assert_eq!(restored.missing_blobs, 1);
    // The engine's own files are as they were: no snapshot left behind.
    assert_eq!(
        fs::read_dir(env.dir.path().join("backup.tmp"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passphrase_is_never_empty_and_says_nothing_of_passwords_that_are_not_there() {
    let env = env(state()).await;
    settled(&env).await;
    let file = env.dir.path().join("sealed.catmailbackup");
    let options = BackupOptions {
        passphrase: Some("".into()),
        ..Default::default()
    };
    let err = env
        .client
        .back_up(&file, options, Job::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    assert!(!file.exists());

    // Encrypted all the same, with no password to take: it doesn't say it has any.
    let keys: String = env.query(
        "SELECT group_concat(secret_key, '\n') FROM
         (SELECT secret_key FROM accounts UNION
          SELECT secret_key FROM identities WHERE secret_key IS NOT NULL)",
    );
    for key in keys.lines() {
        SecretStore::delete(&*env.secrets, key).unwrap();
    }
    let (file, manifest) = back_up_with_passwords(&env).await;
    assert!(backup::is_encrypted(&file).unwrap());
    assert!(!manifest.passwords);
    let read = backup::inspect(&file, Some(&key(&file))).unwrap();
    assert!(!read.passwords);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_with_a_passphrase_brings_the_passwords_along() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, manifest) = back_up_with_passwords(&env).await;
    assert!(manifest.passwords);

    // Nothing of it can be read without the passphrase: not the passwords, not whose
    // mail it is.
    let sealed = fs::read(&file).unwrap();
    assert!(sealed.starts_with(b"age-encryption.org/v1\n-> scrypt "));
    let text = String::from_utf8_lossy(&sealed);
    for secret in ["news-pw", "alice@example.com", "manifest.json"] {
        assert!(!text.contains(secret), "{secret} can be read");
    }
    assert!(backup::is_encrypted(&file).unwrap());
    let (plain, _) = back_up(&env, None).await;
    assert!(!backup::is_encrypted(&plain).unwrap());

    let err = backup::inspect(&file, None).unwrap_err();
    assert!(matches!(err, Error::PassphraseNeeded), "{err:?}");
    let wrong: SecretString = "correct horse?".into();
    let err = backup::unlock(&file, &wrong).unwrap_err();
    assert!(matches!(err, Error::WrongPassphrase), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    let err = backup::unlock(&plain, &passphrase()).unwrap_err();
    assert!(err.to_string().contains("not encrypted"), "{err}");
    // The passphrase is tried once: what it opened reads the file from then on.
    let key = key(&file);
    assert_eq!(backup::inspect(&file, Some(&key)).unwrap(), manifest);
    // A check says how many it would bring, and brings none.
    let checked = backup::check(&file, Some(&key), &Job::new()).unwrap();
    assert_eq!(
        checked.passwords, 2,
        "the account's and the sending address's"
    );

    // No key, the key of another file (this one, written again since the passphrase
    // was asked for), or a file cut short, changes nothing here.
    let before = (listing(env.dir.path()), env.secrets.values().len());
    let err = env.client.stage_restore(&file, None, Job::new()).await;
    assert!(matches!(err, Err(Error::PassphraseNeeded)), "{err:?}");
    fs::remove_file(&file).unwrap();
    back_up_with_passwords(&env).await;
    let err = env
        .client
        .stage_restore(&file, Some(key.clone()), Job::new())
        .await;
    let err = err.unwrap_err();
    assert!(err.to_string().contains("changed since"), "{err}");
    fs::write(&file, &sealed).unwrap();
    let cut = env.dir.path().join("cut.catmailbackup");
    fs::write(&cut, &sealed[..sealed.len() - 40]).unwrap();
    let err = env
        .client
        .stage_restore(&cut, Some(key.clone()), Job::new())
        .await;
    let err = err.unwrap_err();
    assert!(err.to_string().contains("damaged or cut short"), "{err}");
    fs::remove_file(&cut).unwrap();
    assert_eq!(
        (listing(env.dir.path()), env.secrets.values().len()),
        before
    );

    // On another computer: the accounts log in without being asked for anything.
    let (dir, secrets) = elsewhere();
    let staged = client_builder(dir.path(), secrets.clone())
        .restore(&file, Some(&key), &Job::new())
        .unwrap();
    assert_eq!(staged.restored.passwords, 2);
    let mut kept = secrets.values();
    kept.sort();
    assert_eq!(kept, ["news-pw", "pw"]);
    let c = client_builder(dir.path(), secrets.clone()).open().unwrap();
    let account = c.list_accounts().await.unwrap().remove(0);
    c.sync_account(account.id).await.unwrap();
    // Each under the entry its row names here, which isn't the one it had there.
    let db = rusqlite::Connection::open(c.config().db_path()).unwrap();
    let key = |sql: &str| -> String { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    let news = key("SELECT secret_key FROM identities WHERE secret_key IS NOT NULL");
    assert_eq!(secrets.value(&news).as_deref(), Some("news-pw"));
    let there: String = env.query("SELECT secret_key FROM identities WHERE secret_key IS NOT NULL");
    assert_ne!(news, there);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_passwords_a_backup_brought_are_in_entries_of_their_own() {
    let mut env = env(state()).await;
    settled(&env).await;
    let (sealed, _) = back_up_with_passwords(&env).await;
    let (plain, _) = back_up(&env, None).await;
    let keys = |env: &Env| -> Vec<String> {
        let account: String = env.query("SELECT secret_key FROM accounts");
        let identity: String =
            env.query("SELECT secret_key FROM identities WHERE secret_key IS NOT NULL");
        vec![account, identity]
    };
    let before = keys(&env);
    // Changed on this computer since the backup: the backup's is the one restored.
    SecretStore::set(&*env.secrets, &before[0], &"changed since".into()).unwrap();
    assert_eq!(env.secrets.values().len(), 2);

    // Staged: the backup's passwords are in the keyring beside this computer's.
    let c = env.client.clone();
    let staged = c
        .stage_restore(&sealed, Some(key(&sealed)), Job::new())
        .await
        .unwrap();
    assert_eq!(staged.restored.passwords, 2);
    assert_eq!(env.secrets.values().len(), 4);
    // Another backup staged in its place: they went with it.
    c.stage_restore(&plain, None, Job::new()).await.unwrap();
    assert_eq!(env.secrets.values().len(), 2);
    // Staged again and given up on before the app starts again: gone as well.
    c.stage_restore(&sealed, Some(key(&sealed)), Job::new())
        .await
        .unwrap();
    assert_eq!(env.secrets.values().len(), 4);
    fs::remove_file(env.dir.path().join("restore/ready")).unwrap();
    drop(c);
    env.reopen(|b| b).await;
    assert!(!env.client.restored());
    assert_eq!(env.secrets.values().len(), 2);
    assert_eq!(keys(&env), before);

    // Swapped in: the rows name the new entries, and the ones they replace are gone.
    let c = env.client.clone();
    c.stage_restore(&sealed, Some(key(&sealed)), Job::new())
        .await
        .unwrap();
    drop(c);
    env.reopen(|b| b).await;
    assert!(env.client.restored());
    let after = keys(&env);
    for (old, new) in before.iter().zip(&after) {
        assert_ne!(old, new);
        assert_eq!(env.secrets.value(old), None);
    }
    assert_eq!(env.secrets.value(&after[0]).as_deref(), Some("pw"));
    assert_eq!(env.secrets.value(&after[1]).as_deref(), Some("news-pw"));
    assert_eq!(env.secrets.values().len(), 2);
    env.client.sync_account(env.account).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn passwords_are_only_taken_from_a_file_sealed_with_a_passphrase() {
    let env = env(state()).await;
    settled(&env).await;
    let (file, _) = back_up(&env, None).await;
    let key: String = env.query("SELECT secret_key FROM accounts");
    // As no catmail writes it: the passwords in a file anyone could have changed.
    let mut with = entries(&file);
    let secrets = format!(r#"{{"{key}":"someone else's"}}"#);
    with.insert(1, ("secrets.json".to_owned(), secrets.into_bytes()));
    let forged = env.dir.path().join("forged.catmailbackup");
    pack(&forged, &with);

    let (dir, secrets) = elsewhere();
    let staged = client_builder(dir.path(), secrets.clone())
        .restore(&forged, None, &Job::new())
        .unwrap();
    assert_eq!(staged.restored.passwords, 0);
    assert!(secrets.values().is_empty());
}

/// With the age tool itself, where the test environment has it (`CATMAIL_TEST_AGE`, as
/// `testenv/dovecot/run.sh` prints): an encrypted backup is a file of its format, not
/// only one catmail reads back.
#[tokio::test(flavor = "multi_thread")]
async fn the_age_tool_opens_what_catmail_seals_and_seals_what_catmail_opens() {
    let Some(age) = std::env::var_os("CATMAIL_TEST_AGE").map(PathBuf::from) else {
        assert!(
            std::env::var_os("CATMAIL_TESTENV_REQUIRED").is_none(),
            "CATMAIL_TEST_AGE from testenv/dovecot/run.sh is not set"
        );
        eprintln!("skipped: export CATMAIL_TEST_AGE, the age tool's path");
        return;
    };
    let env = env(state()).await;
    settled(&env).await;
    let (sealed, manifest) = back_up_with_passwords(&env).await;
    let (plain, _) = back_up(&env, None).await;

    // Without a terminal the tool takes a passphrase through its `batchpass` plugin,
    // which is beside it.
    let mut path = vec![age.parent().unwrap().to_owned()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let run = |how: &str, from: &Path, to: &Path| {
        let done = std::process::Command::new(&age)
            .env("PATH", &path)
            .env("AGE_PASSPHRASE", "correct horse")
            .args([how, "-j", "batchpass", "-o"])
            .args([to, from])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    };

    let opened = env.dir.path().join("opened.tar.gz");
    run("-d", &sealed, &opened);
    let names: Vec<_> = entries(&opened).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names[..2], ["manifest.json", "secrets.json"], "{names:?}");
    assert_eq!(backup::inspect(&opened, None).unwrap(), manifest);

    let theirs = env.dir.path().join("theirs.catmailbackup");
    run("-e", &plain, &theirs);
    assert!(backup::is_encrypted(&theirs).unwrap());
    let key = key(&theirs);
    let read = backup::inspect(&theirs, Some(&key)).unwrap();
    assert_eq!(read, backup::inspect(&plain, None).unwrap());
    backup::check(&theirs, Some(&key), &Job::new()).unwrap();
}
