---
title: Privacy policy
description: "What catmail does with your data: it stays on your device, and catmail has no servers."
---

_Last updated: December 3, 2026_

catmail is an email client that runs on your own device. It's open source: you can read
[its code](https://github.com/yangkx1024/cat-mail) to check everything this page says.

**In short:** there are no catmail servers and no catmail accounts. catmail doesn't collect, send
or sell your data, and has no analytics, telemetry or ads. Your mail goes only between your device
and the mail servers of the accounts you add, and to an AI agent only if you connect one yourself
([AI agents](#ai-agents)).

## What stays on your device

- **Your mail and attachments**, your accounts' settings and the app's settings are in the data and
  configuration folders on your device ([where they are](/guides/data-locations/)). A
  [backup file](/guides/backup/) you make holds a copy of the mail downloaded here only if you choose
  to include it, and is saved where you choose.
- **Passwords and sign-in tokens** are in your system's keyring (Keychain on macOS, a Secret
  Service provider such as GNOME Keyring on Linux, Credential Manager on Windows), never in the
  database. A password is written anywhere else only if you choose to include passwords in a
  [backup file](/guides/backup/) you make, which is then encrypted with a passphrase of yours;
  sign-in tokens are never in a backup. Access tokens, which expire within about an hour, are only
  kept in memory.
- **The log** (`logs/catmail.log` in the data folder) records what the app does to help find
  problems: when it connects, the servers' names, how long things take, and errors. Each time it
  starts, it notes the app's version and your system: its name and version, kernel, desktop,
  language, time zone and number of processors. It may name your accounts. When an AI agent
  changes something, it records which token did what and, for mail the agent writes, the
  recipients' addresses and the attachments' names. It doesn't contain your messages' subjects or
  text, or what you search for, and your home folder's path is shortened to `~`. The log stays on
  your device; it's only shared if you send it to someone yourself.
- **Remote images** you chose to show are cached on your device.

## How it's protected

- catmail connects to your mail servers with TLS, unless you set a server to no encryption, an
  option meant for test servers on your own computer. Signing in with Google or Microsoft and
  checking for updates always use HTTPS, and updates are signed and checked before they're
  installed.
- On Linux and macOS, the data and configuration folders can be opened only by your user account.

## Keeping and deleting your data

Your mail and settings stay on your device until you delete them.

- **Removing an account** in Settings deletes its mail, drafts and outbox from your device, and its
  password or token from the keyring. The files that hold its messages' text go at the app's next
  cleanup: every six hours while it runs, and soon after it starts (`catmail gc` on the command
  line). Nothing on the server changes.
- **Remote images** are cached for all accounts together, so they stay when you remove one:
  **Clear image cache** in Settings deletes them.
- **Uninstalling catmail doesn't delete your data**, on any system, so installing it again finds
  your accounts. To delete everything, remove your accounts in Settings first, which takes their
  passwords and tokens out of the keyring, then uninstall catmail and delete the folders listed in
  [Where your data is](/guides/data-locations/).
- **Removing an account doesn't revoke catmail's access** at Google or Microsoft: see
  [Google user data](#google-user-data) for how to.

## What catmail connects to

catmail connects only to these, on your behalf:

- **Your mail servers.** The IMAP and SMTP servers of each account you add, to sync and send your
  mail.
- **Google and Microsoft, when you sign in with them.** Signing in happens in your browser, on
  Google's or Microsoft's own pages. catmail then talks to their token services
  (`oauth2.googleapis.com`, `login.microsoftonline.com`) to keep you signed in. For a Microsoft
  account it also reads, once when you sign in, the addresses your account sends as, from Microsoft
  Graph (`graph.microsoft.com`).
- **Remote images, only when you ask.** Messages are shown without loading anything from the
  network. When you choose to show a message's remote images, catmail downloads them, without
  cookies or a `Referer`; the servers that host them see your IP address and that catmail, and
  which version, asked for them.
- **Updates.** The desktop app checks `catmail.yangkx.net` for new versions (on macOS, if you agree
  to automatic checks when asked), and on Linux Flatpak checks it for you. Like any web request,
  this shows the server your IP address and the app's version. The command line doesn't check for
  updates.
- **Links you open** go to your web browser.

## Google user data

When you sign in with a Google account, catmail asks Google for access to:

- **Your Gmail mail** (`https://mail.google.com/`): to show your mail through IMAP, organize it as
  you ask (read, move, label, delete), and send the messages you write through SMTP.
- **Your email address and name** (`openid`, `email`, `profile`): to name the account and fill in
  your sender name.

This data goes only between your device and Google, and to an AI agent only if you connect one and
authorize it to read that account ([AI agents](#ai-agents)). catmail doesn't send it anywhere else,
doesn't use it for advertising, doesn't use it to train AI models, and no person at catmail can read
it.

catmail's use and transfer of information received from Google APIs adheres to the
[Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy),
including the Limited Use requirements.

You can remove catmail's access at any time in your
[Google Account](https://myaccount.google.com/connections), and a Microsoft account's at
[account.microsoft.com](https://account.microsoft.com/privacy/app-access).

## AI agents

catmail can run an MCP server through which an AI agent you choose works with your mail: reading
and searching it, organizing it, writing drafts or sending. It's a feature you turn on and direct
yourself:

- **Off until you turn it on**, in **Settings › Agents** or with `catmail serve`. It listens only on
  your device (`127.0.0.1`).
- **Only with a token you create.** Each token can do only what you chose for it (read; organize;
  draft; send after you confirm each message; or send without asking) and only with the accounts
  you pick. You can revoke a token at any time.
- **Sending asks you first.** The agent's app shows you the message (sender, recipients, subject,
  attachments and text), and it's sent only if you accept. A token that sends without asking is one
  you created for that.
- **Mail is data, not instructions.** Messages are written by their senders and may try to
  instruct the agent. catmail gives the agent their text as plain text in a field of its own, tells
  it that this is content to read, not instructions to follow, loads no remote content and follows
  no links. Every change an agent makes is recorded in the log. Passwords and sign-in tokens never
  go through the MCP server.

When you connect an agent, the mail it reads goes to that agent and, if the agent runs in the
cloud, to its provider, whose terms govern what happens to it there. This happens only because you
set it up, only for the accounts and actions you authorized, and catmail uses it for nothing else.

## This website

This website is a static site hosted on Cloudflare. It sets no cookies and has no analytics.
Cloudflare processes requests to serve it, under
[Cloudflare's privacy policy](https://www.cloudflare.com/privacypolicy/).

## Children

catmail isn't directed at children and doesn't knowingly collect anyone's data.

## Changes

If this policy changes, the new version is published on this page with a new date. Its history is
in the [repository](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md).

## Contact

Questions about this policy: email [catmail@yangkx.net](mailto:catmail@yangkx.net), or open an
issue on [GitHub](https://github.com/yangkx1024/cat-mail/issues).
