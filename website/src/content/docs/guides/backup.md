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

It holds **no mail**: your mail is on the servers and comes back when the accounts sync. It holds
**no passwords or sign-ins**: those stay in the system keyring. The file isn't encrypted, and whoever
opens it can read your drafts and addresses, so keep it somewhere private.

## Back up

- In the app: **Settings › General › Back up…**, then choose where to save the file.
- On the command line: `catmail backup ~/Backups` writes `catmail-<date>.catmailbackup` in that
  folder; give a file name instead to choose it yourself. It never writes over a file that is there.

## Restore

Restoring replaces everything catmail has on this computer: the accounts with their rules and drafts,
the outbox, the settings, and the mail stored here.

- In the app: **Settings › General › Restore…**, or **Restore from a backup…** on the sign-in page
  of a new installation. catmail shows the backup's date and accounts, asks, then restarts.
- On the command line: `catmail restore FILE`. It asks before replacing accounts that are there
  (`--replace` skips the question). `catmail restore --check FILE` reads the whole file and says
  what is in it, changing nothing.

If the app can't open its data any more (damaged, or left by a newer catmail), its window says why and offers **Restore from a backup…** right there; `catmail restore` works then too.

If the backup's settings can't be written back, catmail says so before it restarts: the accounts, rules and drafts are restored all the same, and restoring the backup again later brings the settings.

## After restoring

- The mail downloads again as the accounts sync.
- On the same computer the keyring usually still has your passwords and nothing more is needed. A
  password kept here is used only for the server it was saved for: if the backup names another, or
  catmail's data couldn't be opened to compare, the account asks for it again. On another computer, each account asks once: **Enter password** in the sidebar (or
  `catmail account password`), and **Sign in again** for an account signed in with Google or
  Microsoft.
- Messages that were waiting in the outbox aren't sent on their own: the computer the backup was
  made on may have sent them since. They stay in the outbox for you to send again or cancel.
- A backup made by a newer catmail can't be restored by an older one: update catmail first.
