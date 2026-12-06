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
- settings, imported themes and MCP tokens.

It holds **no mail** unless you [include it](#including-downloaded-mail): your mail is on the servers and
comes back when the accounts sync. It holds
**no passwords** unless you [include them](#including-passwords), and never a sign-in with Google or
Microsoft: those stay in the system keyring. A backup without passwords isn't encrypted, and whoever
opens it can read your drafts and addresses (and your mail, if it is included), so keep it somewhere private.

## Back up

- In the app: **Settings › General › Back up**, then choose where to save the file.
- On the command line: `catmail backup ~/Backups` writes `catmail-<date>-<time>.catmailbackup` in that
  folder; give a file name instead to choose it yourself. It never writes over a file that is there.

### Including downloaded mail

A backup can take along the mail catmail has downloaded to this computer, so that after restoring
nothing has to download again and search works at once. The file is then about as large as
catmail's data folder and takes a while to write: catmail shows how far it is, and **Cancel** (`Ctrl+C`
on the command line) stops it with nothing written.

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
Google or Microsoft are never in a backup: you sign in again after restoring. The file is in the
[age](https://age-encryption.org) format, so the `age` tool can open it too.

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
- A backup with mail in it takes a while to read: catmail shows how far it is, and cancelling leaves
  everything as it was.

If the app can't open its data any more (damaged, or left by a newer catmail), its window says why and offers **Restore from a backup** right there; `catmail restore` works then too.

If the backup's settings can't be written back, catmail says so before it restarts: the accounts, rules and drafts are restored all the same, and restoring the backup again later brings the settings.

## After restoring

- The mail downloads again as the accounts sync. If the backup included downloaded mail, that mail is
  there at once, and only what arrived since downloads.
- Passwords that were in the backup are put in this computer's keyring: those accounts need nothing
  more.
- Without them, on the same computer the keyring usually still has your passwords and nothing more is needed. A
  password kept here is used only for the server it was saved for: if the backup names another, or
  catmail's data couldn't be opened to compare, the account asks for it again. On another computer, each account asks once: **Enter password** in the sidebar (or
  `catmail account password`), and **Sign in again** for an account signed in with Google or
  Microsoft.
- Messages that were waiting in the outbox aren't sent on their own: the computer the backup was
  made on may have sent them since. They stay in the outbox for you to send again or cancel.
- A backup made by a newer catmail can't be restored by an older one: update catmail first.
