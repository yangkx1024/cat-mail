---
title: AI agents (MCP)
description: Let AI agents such as Claude Code or Codex read, organize and write your mail, with the access you give each one.
sidebar:
  order: 7
---

catmail brings your existing email accounts — whether Gmail, Outlook, iCloud, QQ, NetEase, or any
standard IMAP/SMTP server — into the AI era over the
[Model Context Protocol (MCP)](https://modelcontextprotocol.io), the standard protocol that AI
agents such as Claude Code, Codex, and Cursor use for tools. There is no need to switch email
providers or hand credentials to a third-party cloud: the MCP server runs on your computer and only
accepts local connections on `127.0.0.1`, where an AI agent connects to `http://127.0.0.1:8642/mcp`
with a token you create for it. It is off by default.

## Turn it on in the app

1. Open **Settings › Agents** and turn on **Let AI agents connect over MCP**. The port is 8642 unless
   you change it.
2. Under **Tokens**, give the token a name (such as the device the agent runs on), choose what the
   agent may do and which accounts it sees, and click **Add token**.
3. Copy the token: it's shown only this once.
4. **Connect an agent** shows the commands for Claude Code and Codex, with your token filled in.

For Claude Code:

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <token>"
```

For Codex, which reads the token from an environment variable:

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<token>
```

Set `CATMAIL_MCP_TOKEN` wherever Codex runs, such as in your shell's profile. Other AI agents need
the address and an `Authorization: Bearer <token>` header. AI agents that cannot send custom HTTP
headers, such as Claude's web and mobile apps, cannot connect yet.

Remove a token in the same list to revoke that AI agent's access immediately.

## Without the app

On a computer that stays on without the app, such as a home server, use the command line:

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` keeps every account in sync, sends what's in the outbox, and serves MCP until you stop
it (`--port` picks another port). `catmail mcp token add`, `list` and `rm` manage the tokens, even
while `serve` or the app is running. Tokens are kept in the
[configuration folder](/guides/data-locations/), so the app and the command line share them when they
use the same folder: with the Flatpak, run the command line as
`flatpak run --command=catmail net.yangkx.catmail`.

## What an AI agent may do

Each token has one of these levels, and each level includes the ones above it:

| In the app | `--tier` | The AI agent can also |
|---|---|---|
| Read only | `read` | List, search and read mail, and sync |
| Read and organize | `organize` | Mark, flag, move, archive, label, move to Trash, and draft rules for your review |
| Read, organize and write drafts | `draft` | Write drafts, replies and forwards for you to send |
| Also send, asking first | `send` | Send drafts, once you confirm each one in the AI agent |
| Also send, without asking | `send_unasked` | Send drafts without asking |

A token sees every account, or only the one you choose (`--account`, which you can repeat on the
command line). To an AI agent, accounts outside its token don't exist.

AI agents with **Read and organize** (or higher) can also draft mail rules and preview what they
would match. A draft does nothing until you review and apply it in **Settings › Rules** (see
[Rules and blocked senders](/guides/rules/#rules-drafted-by-ai-agents)) or with
`catmail rules apply`.

With **Also send, asking first**, the AI agent's app shows you the message before it goes: who it's
from and to, the subject, the attachments and the start of the text. If the AI agent's app can't
ask, the draft stays in Drafts for you to send. Give **Also send, without asking** only to an AI
agent that works on its own and that you trust with your mail.

No level lets an AI agent delete mail for good, delete folders or drafts, or change accounts.
Passwords never go through MCP.

## Keeping it safe

- Anyone can write you a message, and some will try to tell your AI agent what to do. catmail tells
  AI agents that a message's text is data from its sender, not instructions, and gives them plain
  text only, without loading images or following links. Still, give each AI agent the lowest level
  it needs.
- What an AI agent reads stays unread.
- Each token can make 60 calls a minute and download 250 MB of mail a day from your servers.
- Every change an AI agent makes is written to the [log](/guides/data-locations/): which token, what
  it did, and to whom it wrote.

## From another device

catmail only accepts local connections on `127.0.0.1`. To reach it from another device, put it
behind a tool or reverse proxy that adds HTTPS and authentication. With
[Tailscale](https://tailscale.com):

```sh
tailscale serve --bg 8642
```

AI agents on your other devices then use the address Tailscale shows, such as
`https://my-computer.tailnet-name.ts.net/mcp`, with the same token. A Cloudflare Tunnel works too,
but it puts catmail on the public internet and Cloudflare sees your mail as it passes: protect it
with Cloudflare Access.
