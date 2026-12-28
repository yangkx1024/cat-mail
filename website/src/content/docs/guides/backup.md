---
title: Back up and restore
description: Save your accounts, rules, drafts and settings to one file, and put them back on this or another computer.
sidebar:
  order: 8
---

A backup is one file (`.catmailbackup`) with what no mail server keeps for you:

- your accounts and the addresses they send as;
- rules and blocked senders;
- drafts and the outbox, with their attachments;
- settings (including templates), imported themes and MCP tokens.

By default, a backup contains **no mail**. Your messages stay on your mail servers and return when you
sync, unless you choose to [include downloaded mail](#including-downloaded-mail).

A backup also contains **no passwords** unless you choose to [include passwords](#including-passwords).
Google and Microsoft sign-in tokens are never included; they stay in your system keyring.

Backups without passwords are not encrypted. Anyone who opens the file can read your drafts and
addresses (and your mail, if included), so store it somewhere private.

## Back up

- In the app: **Settings › General › Back up**, then choose where to save the file.
- On the command line: `catmail backup ~/Backups` writes `catmail-<date>-<time>.catmailbackup` in that
  folder; give a file name instead to choose it yourself. It never overwrites an existing file.

### Including downloaded mail

A backup can take along the mail catmail has downloaded to this computer, so that after restoring
nothing has to download again and search works at once. The file is then about as large as
catmail's data folder and takes a while to write: catmail shows progress while writing, and
**Cancel** (`Ctrl+C` on the command line) stops it without writing a file.

- In the app: choose **Back up** and turn on **Include downloaded mail** in the dialog.
- On the command line: `catmail backup --full FILE`.

It is a copy of what was downloaded, not an archive of your mailboxes: messages catmail hadn't
downloaded aren't in it, and the servers remain where your mail is kept.

### Including passwords

App passwords are often shown only once, so a backup can take your accounts' passwords along. The
whole file is then encrypted with a passphrase you choose:

- In the app: choose **Back up**, turn on **Include passwords** in the dialog, and enter the passphrase twice.
- On the command line: `catmail backup --passwords FILE` asks for the passphrase twice
  (`--passphrase-stdin` reads it from standard input instead).

Restoring takes the same passphrase, and **a forgotten passphrase can't be recovered**. Sign-ins with
Google or Microsoft are never in a backup: you sign in again after restoring. Encrypted backups use
the [age](https://age-encryption.org) encryption format, so you can also open them with the `age`
tool.

## Restore

Restoring replaces everything catmail has on this computer: the accounts with their rules and drafts,
the outbox, the settings, and the mail stored here.

- In the app: **Settings › General › Restore**, or **Restore from a backup** on the sign-in page
  of a new installation. catmail shows the backup's date and accounts, asks, then restarts.
- On the command line: `catmail restore FILE`. It asks before replacing accounts that are there
  (`--replace` skips the question). `catmail restore --check FILE` reads the whole file and says
  what is in it, changing nothing.
- An encrypted backup asks for its passphrase first (on the command line, `--passphrase-stdin` reads
  it from standard input).
- A backup with mail in it takes a while to read: catmail shows progress while reading, and
  cancelling leaves everything as it was.

If the app can't open its data any more (damaged, or left by a newer catmail), its window says why and offers **Restore from a backup** right there; `catmail restore` works then too.

If the backup's settings can't be written back, catmail says so before it restarts: the accounts, rules and drafts are restored all the same, and restoring the backup again later brings the settings.

## After restoring

- The mail downloads again as the accounts sync. If the backup included downloaded mail, that mail is
  there at once, and only what arrived since downloads.
- Passwords that were in the backup are put in this computer's keyring: those accounts need nothing
  more.
- Without them, on the same computer the keyring usually still has your passwords and nothing more
  is needed. Saved passwords are tied to the server address they were created for: if the server
  address changed, or catmail could not read its previous data to compare, you will be asked for the
  password again. On another computer, each account asks once: **Enter password** in the sidebar (or
  `catmail account password`), and **Sign in again** for an account signed in with Google or
  Microsoft.
- Messages that were waiting in the outbox aren't sent on their own: the computer the backup was
  made on may have sent them since. They stay in the outbox for you to send again or cancel.
- A backup made by a newer catmail can't be restored by an older one: update catmail first.
