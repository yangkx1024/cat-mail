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
- **Passwords and sign-in tokens** are stored in your system's keyring (Keychain on macOS, a Secret
  Service provider such as GNOME Keyring on Linux, or Credential Manager on Windows) and never in
  the database. Passwords are written elsewhere only when you choose to include them in a
  [backup file](/guides/backup/), which is encrypted with a passphrase you set. Sign-in tokens are
  never included in a backup. Short-lived access tokens expire within about an hour and are kept
  only in memory.
- **The log** (`logs/catmail.log` in the data folder) records app activity to help diagnose issues:
  connection times, server names, how long steps take, and errors. On each startup, it notes the
  app version and system details (OS name and version, kernel, desktop environment, language, time
  zone, and number of processors), and may include your account names. When an AI agent makes a
  change, the log records which token did what—and for messages the agent writes, the recipients'
  addresses and attachment names. It doesn't contain message subjects, message text, or your search
  queries, and your home folder's path is shortened to `~`. The log stays on your device unless you
  choose to send it to someone.
- **Remote images** you chose to show are cached on your device.

## How it's protected

- catmail connects to your mail servers using TLS, unless you set a server to no encryption (an
  option intended for local test servers on your own computer). Signing in with Google or Microsoft
  and checking for updates always use HTTPS. Updates are signed and verified before they're
  installed.
- On Linux and macOS, the data and configuration folders can be opened only by your user account.

## Keeping and deleting your data

Your mail and settings stay on your device until you delete them.

- **Removing an account** in Settings deletes its mail, drafts, and outbox from your device, along
  with its password or token from the keyring. The files holding its message bodies are removed
  during the app's next cleanup, which runs shortly after startup and every six hours while the app
  is open (or manually with `catmail gc`). Nothing on the server changes.
- **Remote images** are cached for all accounts together, so they stay when you remove one. Use
  **Clear image cache** in Settings to delete them.
- **Uninstalling catmail doesn't delete your data** on any system, so reinstalling it keeps your
  accounts intact. To delete everything, first remove your accounts in Settings (which removes their
  passwords and tokens from the keyring), then uninstall catmail and delete the folders listed in
  [Where your data is](/guides/data-locations/).
- **Removing an account doesn't revoke catmail's access** at Google or Microsoft. See
  [Google user data](#google-user-data) for instructions on revoking access.

## What catmail connects to

catmail connects only to these, on your behalf:

- **Your mail servers.** The IMAP and SMTP servers of each account you add, to sync and send your
  mail.
- **Google and Microsoft, when you sign in with them.** Signing in happens in your browser on
  Google's or Microsoft's own pages. Afterward, catmail communicates with their token services
  (`oauth2.googleapis.com`, `login.microsoftonline.com`) to keep you signed in. For a Microsoft
  account, it also reads once during sign-in the addresses your account sends as from Microsoft
  Graph (`graph.microsoft.com`).
- **Remote images, only when you ask.** Messages are shown without loading anything from the
  network. When you choose to show a message's remote images, catmail downloads them without
  cookies or a `Referer` header. The servers hosting those images see your IP address and which
  version of catmail requested them.
- **Updates.** The desktop app checks `catmail.yangkx.net` for new versions (on macOS, if you agree
  to automatic checks when prompted; on Linux, Flatpak checks it for you). Like any web request,
  this reveals your IP address and app version to the server. The command line doesn't check for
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
- **Mail is data, not instructions.** Incoming messages come from their senders and may try to
  instruct the agent. catmail passes their text as plain text in a dedicated field and tells the
  agent that this is content to read, not instructions to follow. It loads no remote content and
  follows no links. Every change an agent makes is recorded in the log, and passwords and sign-in
  tokens never go through the MCP server.

When you connect an agent, the mail it reads goes to that agent—and if the agent runs in the cloud,
to its provider, whose terms govern how it is handled there. This happens only because you set it
up, only for the accounts and actions you authorized, and catmail uses it for nothing else.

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
