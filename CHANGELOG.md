# Changelog

Releasing publishes the content under `Unreleased` as the release notes (for GitHub Releases, in-app update windows, and GNOME Software) and moves it under the new version heading. Write plain paragraphs and single-level `- ` bullet lists only so Flatpak metadata can render them cleanly.

## Unreleased

- Replaced the third-party `imap-proto` library with catmail's own IMAP response parser, fixing a crash when a server returns `INTERNALDATE NIL`, tolerating unrecognized extension responses during sync, and avoiding extra copies when downloading message bodies.
- Sync now verifies every IMAP search response instead of treating a missing response line as an empty result, preventing incomplete server replies from removing local mail or duplicating moves, while continuing to support servers such as iCloud that omit the `SEARCH` line when nothing matches.
- Fixed garbled non-ASCII attachment names (such as GBK, Big5, or Shift_JIS) on large messages downloaded part by part from iCloud and similar servers that re-encode raw header bytes as Latin-1, and read raw non-UTF-8 attachment names directly from `BODYSTRUCTURE` without an extra server fetch.
- On Linux, if the desktop Secret Service keyring starts after catmail (such as at login), catmail now retries opening it instead of requiring a restart.
- Updated dependencies (`zbus` 6, `html2text`, and Native Shell `0.12`) to address security advisories and stay current.

## 0.1.9 - 2026-12-30

- In the reader, other messages in a conversation now appear in labeled **Earlier messages** and **Newer messages** sections separated from the open message, showing up to three nearby messages on each side with a button to reveal three more at a time.
- Conversation rows in the message list now label their message count (for example, "2 messages" instead of "2").

## 0.1.8 - 2026-12-28

- Messages in a thread are now grouped into conversations by default (turn this off in **Settings › Reading** with **Group messages by conversation**). Each conversation takes one row in the list with its message count, and actions on that row apply to all its messages in the folder. In the reader, earlier and later messages in the conversation (including your replies in Sent) appear alongside the open message so you can switch between them.
- Replies fold trailing quoted text in the reader behind **Show quoted text**.
- Drafts written in other mail apps can now be edited in catmail via **Edit** in **Drafts**, keeping their attachments, quoted replies, and unfinished recipients. Closing a draft without making changes leaves the original untouched on the server.
- Create reusable templates and quick replies in **Settings › Templates** and insert them from the **Templates** menu in the composer. Inserting a template fills the subject only when it is empty, so replies keep their subject.
- Turn on **Always show the reading pane** in **Settings › Reading** to keep the three-pane layout visible when no message is selected.
- The main window now remembers its position, size, and sidebar and message-list widths when reopened.
- Check messages faster in the message list: `Ctrl+A` (`Cmd+A` on macOS) checks all loaded messages, `Ctrl+click` (`Cmd+click`) toggles one row without opening it, and `Shift+click` checks or unchecks a range.
- Right-click **Junk** or **Trash** in the sidebar (either an account's folder or the unified one) to **Erase Junk mail** or **Empty Trash** at once, after a confirmation showing how many messages will be permanently removed.
- The combined top section of the sidebar is now labeled **Unified Folders**, keeps **All Mail** and **Important** inside their own accounts, and shows which accounts each merged folder or label belongs to on hover.
- On Linux, opening a very long message no longer breaks the reading pane until restart: pages past the height limit stop with an **Open in browser** button to view the rest.
- Fixed the app icon in **Settings › About** drawing without its mask.

## 0.1.7 - 2026-12-24

- With several accounts, the top of the sidebar now combines all their folders, not just inboxes: Drafts, Sent, Archive, Flagged, and the rest, with other folders and Gmail labels under **Folders** and **Labels**.
- **Drafts** also lists drafts written in other mail apps, which you can read, move, or delete.
- The composer suggests addresses from your mail as you type in **To**, **Cc**, or **Bcc**, listing people you've written to first. Pick one with the arrow keys and `Enter`, or click it.
- The app icon shows the unread count on the Windows taskbar and on Linux docks that support it, as it already did in the macOS Dock.
- On macOS, **Settings…** (`Cmd+,`) is in the app menu.
- On macOS, autocorrect no longer changes addresses, server and folder names, or searches as you type them.
- Fixed some HTML messages slowing down and going blank while open.

## 0.1.6 - 2026-12-18

- The **Text size** setting is back in **Settings › Appearance**, along with `Ctrl++`, `Ctrl+-`, and `Ctrl+0` (`Cmd` on macOS) in any window. **Default** follows your system's text size, and message bodies keep their own sizes.
- Move messages by dragging them from the message list onto a folder in the sidebar (or onto a label on Gmail). Dragging a checked message moves all checked messages together.
- Reorder rules within an account by dragging them in **Settings › Rules**; **Move up** and **Move down** stay available in each rule's menu.

## 0.1.5 - 2026-12-10

- Confirmation dialogs and notifications no longer appear behind Settings or other open dialogs.
- Long waiting messages, such as the one in the sign-in-again dialog, now wrap instead of running off the edge.

## 0.1.4 - 2026-12-07

- Back up your accounts, sending addresses, rules, blocked senders, drafts, outbox, and settings into a single file via **Settings › General** (**Back up**) or `catmail backup`. By default, backups exclude downloaded mail (accounts resync it after restore) and passwords. Turn on **Include downloaded mail** (`catmail backup --full`) to include locally cached mail (with a progress bar and Cancel while writing), and **Include passwords** (`catmail backup --passwords`) to encrypt the entire file with a passphrase you choose.
- Restore a backup on the same or another computer via **Settings › General** (**Restore**), **Restore from a backup** on the sign-in screen or the data-open error window, or `catmail restore`. Encrypted backups require the same passphrase, and large backups show a progress bar with Cancel while reading.
- When a login is rejected or its password is missing from the keyring, the CLI error message now names the exact command to re-enter the password.
- Settings › About links to the website and shows the copyright.
- Update a changed account or identity password without removing and re-adding the account: click **Enter password** in the sidebar after a rejected login, click the key button in **Settings › Accounts**, or run `catmail account password` (`catmail identity password` for a sending address with its own login).

## 0.1.3 - 2026-12-05

- Rules sort the mail arriving in each account's inbox: by sender, recipient, subject,
  words, attachment or size, they archive it, mark it read, star it, move it to a folder
  (on Gmail, label it), or send it to Junk or Trash. Manage them in Settings › Rules or
  with `catmail rules`, create one from a message or a search, preview matching mail as
  you edit, and optionally apply a rule to mail already in the inbox.
- Blocking a sender or a whole domain (`@domain`) sends their mail to Junk in every
  account, from a message's toolbar, Settings › Rules, or `catmail block`.
- AI agents can draft rules over MCP and preview matching messages; drafts stay inactive
  until you review and apply them in Settings › Rules or with `catmail rules apply`.
- With a dark theme, mail with a few dark styles of its own is now recolored like other
  mail: its text was left near-black on the dark page, hard to read.
- Popup menus in the desktop app no longer stop responding when the list or view behind
  them refreshes while the menu is open.
- On mail servers that only search ASCII (such as Exchange and Outlook.com), non-ASCII
  searches no longer repeat a rejected server search on every query.

## 0.1.2 - 2026-12-03

- Settings has an About section: the version, with the commit it was built from, and a
  link to the project.
- The text size setting and its Ctrl + / Ctrl − / Ctrl 0 shortcuts are gone: they no
  longer changed anything.
- Resting the pointer beside the sidebar's settings button no longer shows an empty
  tooltip.
- On macOS, updates download only what changed, not the whole app.
- On macOS, starting from this version, the app automatically reopens its window after
  installing an update if one was open beforehand.

## 0.1.1 - 2026-12-03

- The desktop app is shown in English, Chinese and Japanese.

## 0.1.0 - 2026-12-02

- First release.
