---
title: Where your data is
description: The folders where catmail keeps your mail, settings and logs.
sidebar:
  order: 9
---

catmail keeps everything on your device, in two folders:

- **Data**: your mail, attachments and the log (`logs/catmail.log`).
- **Configuration**: settings and the MCP tokens.

| System | Data | Configuration |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux (Flatpak) | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

The command line can use other folders: `--data-dir` and `--config-dir`, or the
`CATMAIL_DATA_DIR` and `CATMAIL_CONFIG_DIR` environment variables.

Passwords and sign-in tokens aren't in these folders: they're in the system keyring.

To move catmail to another computer or keep a copy of your accounts, rules, and drafts, do not copy
these folders directly; use [Back up and restore](/guides/backup/) instead.

Only one catmail can use a data folder at a time. While the app is running, even in the
background, the command line can't open the same folder, except for `catmail mcp token`.
