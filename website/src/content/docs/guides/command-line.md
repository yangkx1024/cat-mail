---
title: Command line
description: Read, write and organize mail from the terminal with the catmail command.
sidebar:
  order: 6
---

`catmail` does in a terminal what the app does: add accounts, sync, read, search, write and
organize mail. It comes with the Flatpak (`flatpak run --command=catmail net.yangkx.catmail`) and as
its own download for each system; see [Download](/download/).

Run `catmail --help`, or `catmail <command> --help`, for every option. Messages are identified by the ID
shown in `catmail ls`. If you have more than one account, pass `-a <address>` to choose one when
a command asks for it.

## Accounts

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

With a password, `account add` asks for it, or reads it from the first line of standard input with
`--password-stdin`. The servers use TLS on ports 993 and 465 unless you say otherwise
(`--imap-security`, `--smtp-security`, `--imap-port`, `--smtp-port`). The account is saved only once
the servers accept the login. After you change the password at your provider,
`catmail account password <account>` takes the new one.

`--oauth google` or `--oauth microsoft` opens your browser to sign in. If this machine has no browser
(for example, a remote server), open the printed URL in a browser on another device, finish
signing in, and paste the final redirect URL back into the terminal. When a sign-in expires,
`catmail account reauth <account>` signs in again.

`catmail identity add` adds another address to send from, and `catmail identity password <id>` sets
a new password or SMTP API key for it; `catmail identity --help` lists the rest.

## Sync and read

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:alex "quarterly report"
```

- `sync` fetches the folders and the list of messages once. `watch` keeps every account in sync
  until you press `Ctrl+C`.
- `ls` without a folder lists the folders. In a list of messages, `*` marks unread, `!` flagged and
  `@` attachments. `--only` takes `unread`, `read`, `flagged` or `unflagged`, in `search` too.
- `read` downloads the message if needed and shows its text. Reading a message does not mark it as
  read; run `catmail mark 42 --read` to do so. `--save` saves attachments to a folder.
- `search` searches subjects, addresses, and the downloaded text of messages. Every word must
  match; `from:`, `to:`, and `subject:` search one field. Chinese, Japanese, and Korean text matches
  partial words (substring matching). `--server` also asks the servers about messages whose text
  has not been downloaded.

## Write and send

```sh
catmail compose --to sam@example.com -s "Weekly report" --body-file report.txt --attach report.pdf
catmail reply 42 --all --body "Thanks!"
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`, `reply` and `forward` save a draft, so you can check it first; add `--send` to send right
away. `--body-file -` reads the text from standard input.

What you send goes through the outbox. `catmail outbox` lists what isn't sent yet. If the
connection drops just as a message is handed over, catmail can't tell whether it arrived, and it never
sends it again on its own: check with a recipient, then use `catmail outbox mark-sent` or
`catmail outbox retry`.

## Organize

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` moves messages to Trash; `--permanent` deletes them for good. `label` is for Gmail.

Changes are made on your computer first and reach the server right after. If the server can't be
reached, they wait: `catmail ops` lists them, and `catmail sync` or `catmail ops flush` sends them.

## Rules and blocking

```sh
catmail rules list
catmail rules preview --from newsletters@example.com --larger 5M
catmail rules add --from newsletters@example.com --archive --read --apply-to-inbox
catmail rules drafts
catmail rules apply 3
catmail block spam@example.com
catmail block @spam-domain.example
catmail blocked
```

`catmail rules` manages each account's local rules (`list`, `add`, `edit`, `mv`, `enable`,
`disable`, `rm`, `run`, `preview`) and reviews rules drafted by AI agents (`drafts`, `apply`,
`discard`). `catmail block`, `unblock` and `blocked` manage the shared block list across every
account; see [Rules and blocked senders](/guides/rules/).

## Back up and restore

```sh
catmail backup ~/Backups                 # writes catmail-<date>-<time>.catmailbackup there
catmail backup --full ~/Backups          # with the mail downloaded here, too
catmail backup --passwords ~/Backups     # with the passwords, encrypted with a passphrase it asks for
catmail restore --check FILE             # reads the whole file and says what is in it
catmail restore FILE                     # replaces what this computer has; --replace doesn't ask
```

A backup has your accounts, rules, drafts, outbox and settings, mail only with `--full`, and passwords only with
`--passwords` (restoring then asks for the passphrase; `--passphrase-stdin` reads it from standard
input); see [Back up and restore](/guides/backup/). After restoring on another computer,
`catmail sync` says which accounts need `catmail account password` or `catmail account reauth`.

## Scripts

Add `--json` to any command for output a program can read. The exit status says what happened:

| Status | Meaning |
|---|---|
| `0` | Done |
| `1` | Failed |
| `2` | Wrong usage |
| `3` | Queued locally; run `catmail sync`, `ops flush`, or `outbox flush` to finish |
| `4` | A message may or may not have been delivered: see `catmail outbox` |

## While the app is open

Only one `catmail` process can access your mail data at a time. While the app is running (even in
the background), the command line cannot open the same data folder and reports an error. Quit the
app first, or let your scripts and AI agents connect to it over [MCP](/guides/ai-agents/). On a
machine without the app, run `catmail watch` to keep mail synced, or `catmail serve` to sync and
serve MCP.

`--data-dir` and `--config-dir` (or `CATMAIL_DATA_DIR` and `CATMAIL_CONFIG_DIR`) point the command line
at other folders; see [Where your data is](/guides/data-locations/).
