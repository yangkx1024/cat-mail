---
title: Questions and answers
description: Answers to common questions about catmail.
sidebar:
  order: 10
---

## Is catmail built with Electron?

No. catmail is written in Rust using each system's native UI toolkit (GTK 4 on Linux, AppKit on
macOS, and Win32 on Windows). Message bodies are rendered in the system WebView (`WebKitGTK`,
`WKWebView`, or `WebView2`) without bundling Chromium.

## Which email providers does catmail support?

catmail works with any standard IMAP and SMTP server. Google (Gmail and Google Workspace) and
Microsoft (Outlook.com and Microsoft 365) support browser-based OAuth 2.0 sign-in, Gmail labels are
preserved natively, and providers such as iCloud Mail, QQ Mail, and NetEase Mail connect with an
app password; see [Getting started](/guides/getting-started/).

## Can I use catmail with AI agents such as Claude Code, Codex, or Cursor?

Yes. catmail includes a built-in local Model Context Protocol (MCP) server that listens only on
`127.0.0.1` and is off by default, letting you connect any of your traditional IMAP/SMTP, Gmail, or
Outlook accounts to AI agents without switching providers or uploading credentials to a cloud
service. Each agent gets its own token scoped to chosen accounts and one of five permission levels,
from read-only to sending, with confirmation before sending by default; see
[AI agents (MCP)](/guides/ai-agents/).

## Does catmail work offline and support CJK full-text search?

Yes. All synced mail is stored locally in SQLite so you can read, search, and organize without an
internet connection, including full-text search across English, Chinese, Japanese, and Korean.
Changes made offline are queued locally and synced once you reconnect.

## Does catmail support conversation view, unified folders, and a three-pane layout?

Yes. Messages in a thread are grouped into conversations by default (which can be turned off in
**Settings › Reading**), with earlier and later messages shown in the reader and trailing quoted text
folded automatically. When you add multiple accounts, **Unified Folders** combines their folders and
labels at the top of the sidebar. The reading pane is collapsible by default, or you can turn on
**Always show the reading pane** in **Settings › Reading** for a permanent three-pane layout; the
window remembers its size, position, and pane widths.

## Does catmail include a calendar, contacts manager, or PGP encryption?

No. catmail focuses on fast, local-first email with a desktop app, a
[command-line interface](/guides/command-line/), and local [MCP support](/guides/ai-agents/). It
does not bundle a calendar, RSS reader, or PGP/S/MIME encryption.

## Does my mail go through a catmail server?

No. catmail has no server: it talks to your mail provider directly, and keeps your mail, settings and
log [on your device](/guides/data-locations/). The [privacy policy](/privacy/) lists everything it
connects to.

## Sign in with Google doesn't work for me

While Google reviews catmail, signing in with Google works only for test users. Until then, add Gmail
with an app password: see [Getting started](/guides/getting-started/#gmail).

## My Gmail labels show as folders

catmail shows Gmail's labels under **Labels** when Gmail lets IMAP see All Mail. If it doesn't, the
sidebar says so and labels show as folders. In Gmail's settings, under **Labels**, turn on **Show in
IMAP** for All Mail.

## A message's images don't show

catmail doesn't load anything from the internet when you open a message: remote images can tell the
sender when and where you read it. To see them, choose **Show remote images** in the message.

## The window is closed, but catmail is still running

That's **Keep running after the window is closed**, on by default: catmail stays in the system tray
or menu bar to keep your mail in sync and tell you about new mail. Quit it from the tray menu or with
`Ctrl+Q` (`Cmd+Q` on a Mac), or turn the setting off in **Settings › General**.

## The command line says another catmail is already using the folder

Only one catmail instance can open your mail folder at a time. The app is already running,
possibly in the background. Quit it first, or let your scripts use the running app over
[MCP](/guides/ai-agents/). `catmail mcp token` works either way.

## A message in the outbox says "Delivery not confirmed"

The connection dropped after the message reached your mail server but before the server confirmed
it, so it may have arrived. catmail never sends it again on its own, so that nobody gets it twice.
Check with a recipient, then choose **Mark as sent**, or **Send again** if it didn't arrive.

## catmail can't save my password on Linux

catmail keeps passwords in your desktop's keyring using Linux's Secret Service keyring protocol.
Most desktops include one. On a minimal setup, install GNOME Keyring or KeePassXC (with its
Secret Service integration turned on).

## Windows warns me about the installer

The installer isn't code-signed yet, so SmartScreen may warn you: click **More info**, then
**Run anyway**. See [Install on Windows](/install/windows/).

## Where do I report a problem?

Open an issue on [GitHub](https://github.com/yangkx1024/cat-mail/issues). The log, `logs/catmail.log`
in the [data folder](/guides/data-locations/), helps. It doesn't contain your messages, but it may
contain your email addresses, so look through it before you attach it.
