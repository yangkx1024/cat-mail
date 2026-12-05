---
title: Rules and blocked senders
description: Automatically sort arriving mail with local rules, block unwanted senders, and review rules drafted by AI agents.
sidebar:
  order: 3
---

Rules sort mail arriving in each account's Inbox automatically. Blocked senders send mail from
chosen addresses or domains straight to Junk across every account. Both run locally on your
device and sync the resulting changes to your mail servers — nothing is configured on the server,
and rules never forward messages or delete them permanently.

## Create a rule

You can create a rule in three ways:

- Open **Settings › Rules** and click **New rule**.
- In any message's toolbar, choose **Filter messages like this** to start a rule from that message.
- While searching, open the filter menu and choose **Create rule from search**.

Fill in at least one condition — every filled-in condition must match:

- **From** and **To**: addresses, names or domains. Separate alternatives with commas (for example
  `news@example.com, @alerts.example.com`).
- **Subject**, **Has the words** and **Doesn't have**: words to match or exclude across the
  message, including its body.
- **Has an attachment**, **Larger than** and **Smaller than**: sizes take units such as `5 MB` or
  `500 KB` (a bare number means megabytes).

Then choose what matching mail should do: **Skip the Inbox** (archive), **Mark as read**,
**Flag**, **Move to** a folder (on Gmail, **Add label**), **Move to Junk** or **Move to Trash**.
A rule can send a message to one place only — Skip the Inbox, a folder, Junk or Trash — though on
Gmail you can combine Skip the Inbox with a label.

As you edit, catmail counts how many messages in the Inbox match and previews the newest three.
Check **Also apply to mail already in the Inbox** to sort matching messages right away.

## How rules run

Rules belong to a single account and run in order from top to bottom in **Settings › Rules** (use
the menu on a rule to **Move up** or **Move down**, toggle its switch to pause it, or edit and
delete it).

- Rules run on new mail arriving in the Inbox during sync, including mail that arrived while
  catmail was closed. Initial sync never runs rules, so existing mail isn't moved unexpectedly.
- When several rules match the same message, flags, read state and Gmail labels combine; for where
  the message goes, the first matching rule wins.
- Mail that a rule moves out of the Inbox or marks read does not trigger a new-mail notification.
- If a folder a rule needs is deleted, that rule pauses until you edit it and pick another folder.

## Blocked senders

Block a sender from a message's toolbar (**Block sender**), or add an address (`name@example.com`)
or a whole domain (`@example.com`) in **Settings › Rules** under **Blocked senders**.

- The block list is shared by every account and runs before any rules. Blocking from a message
  also moves that message to Junk right away.
- Blocked messages show a banner at the top with an **Unblock** button. You can also remove
  entries in **Settings › Rules**.

## Rules drafted by AI agents

AI agents connected over [MCP](/guides/ai-agents/) with **Read and organize** access or higher can
draft rules and preview what they would match. A draft does nothing until you approve it:

1. When an agent proposes a rule, catmail notifies you and shows a count beside the settings
   button.
2. Open **Settings › Rules** under **Waiting for review** to inspect the conditions, actions (and
   any changes to an existing rule) and Inbox preview.
3. Click **Apply** to activate the rule (optionally on mail already in the Inbox too) or
   **Discard** to reject it.

## Command line

You can also manage rules, review drafts and block senders from the terminal with `catmail rules`,
`catmail block`, `catmail unblock` and `catmail blocked`; see
[Command line](/guides/command-line/#rules-and-blocking).
