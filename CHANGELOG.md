# Changelog

Releasing publishes the content under `Unreleased` as the release notes (for GitHub Releases, in-app update windows, and GNOME Software) and moves it under the new version heading. Write plain paragraphs and single-level `- ` bullet lists only so Flatpak metadata can render them cleanly.

## Unreleased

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
