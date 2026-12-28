---
title: Settings
description: What each part of catmail's settings does.
sidebar:
  order: 2
---

Open the settings with `Ctrl+,` (`Cmd+,` or **Settings…** in the app menu on a Mac) or the gear at
the bottom of the sidebar. Every change takes effect at once, in every open window.

## General

- **Language**: the system's, or English, Simplified Chinese, Traditional Chinese or Japanese.
- **Open at login**: catmail starts when you log in. If it keeps running after the window is
  closed, it starts in the background without opening a window.
- **Keep running after the window is closed** (on by default): catmail stays in the system tray
  or menu bar, keeps your mail in sync and sends what's in the outbox. Quit it from the tray
  menu or with `Ctrl+Q`. When this is off, closing the last window quits catmail.
- **Notify about new mail** (on by default).
- **Backup**: **Back up** saves your accounts, rules, drafts, templates and settings to a file, and
  **Restore** restores your data from a backup file; see [Back up and restore](/guides/backup/).
  **Back up** asks whether to include downloaded mail and passwords. If you include passwords, the
  backup is encrypted with a passphrase you enter.

## Appearance

Choose **System**, **Light** or **Dark**, and a theme for each. See [Themes](/guides/themes/).

**Text size** makes the text of the app smaller or larger; **Default** follows your system's text
size. `Ctrl++`, `Ctrl+-` and `Ctrl+0` change it from any window. Messages keep the sizes they were
written with.

## Accounts

- **Add account** opens the same sign-in as the first time you opened catmail.
- **Remove account** deletes the account's mail, drafts and outbox from this computer, and removes its
  password or sign-in from your system's keyring (Keychain on macOS, Credential Manager on Windows,
  or keyring on Linux). Nothing changes on the server.
- **Change password** (the key button) takes a new password for an account that signs in with
  one, or for a sending address with a login of its own, after you change it at your provider.
  It is saved once the server accepts it.
- **Add sending address** lets an account send as another address, through that address's
  own SMTP server. **Make default** picks the address new messages are from. If you remove an
  address, any drafts using it will send from your default address instead.
- **Server saves to Sent**: turn it on for a sending address whose server already puts a copy
  of what it sends in Sent (Gmail's does), so catmail doesn't save a second one.

## Reading

- **Always show the reading pane** (off by default): keeps the three-pane layout visible even when no
  message is selected. When off, the reading pane opens when you select a message and closes when you
  clear the selection.
- **Group messages by conversation** (on by default): groups messages in a thread into a single row
  with its message count, and applies actions on that row to all its messages in the folder. In the
  reader, earlier and later messages in the conversation appear alongside the open message.
- **Mark messages as read when opened** (on by default).
- **Remote images**: messages open without loading anything from the internet. To see a
  message's images, choose **Show remote images** in it. The images you chose to show are kept on
  this computer and show again right away without being downloaded again. **Clear image cache**
  deletes them.

## Rules

Automatically sort arriving mail, review rules drafted by AI agents, and manage blocked senders.
See [Rules and blocked senders](/guides/rules/).

## Templates

Create, edit and delete reusable message templates and quick replies with a name, default subject and
body text. Once you have at least one template, a **Templates** menu appears in the composer to
insert the text at the cursor; the template's subject fills the subject line only when it is empty,
so replies keep their subject. Templates are saved with your settings and included in backups.

## Agents

Lets AI agents use your mail over MCP. See [AI agents (MCP)](/guides/ai-agents/).

## About

Shows the installed version, build commit, and links to the project.
