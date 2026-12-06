# Changelog

A release publishes the section under Unreleased as its notes, on the GitHub release, in
the apps' update window and in GNOME Software, and moves it under the new version's
heading. Write paragraphs and `- ` lists one level deep only: what the Flatpak's metadata
can show.

## Unreleased

- Back up your accounts, sending addresses, rules, blocked senders, drafts, outbox and
  settings to one file and restore it on this or another computer: Back up and Restore
  in Settings › General, Restore from a backup on the sign-in page and in the window that
  says the mail data couldn't be opened, or `catmail backup` and `catmail restore`. A backup
  holds no mail, which comes back as the accounts sync, unless you turn on Include
  downloaded mail (`catmail backup --full`): the mail kept on this computer then goes along,
  with a progress bar and Cancel while the larger file is written or read. It holds no passwords unless you
  turn on Include passwords when backing up (`catmail backup --passwords`), which encrypts the whole file
  with a passphrase you choose; restoring takes the same passphrase.
- When a login is rejected or the keyring has no password for it, the command line names
  the command that takes the password again.
- Settings › About links to the website and shows the copyright.
- After you change a password at your provider, enter the new one instead of removing the
  account and adding it again: with Enter password in the sidebar once the server rejects the
  old one, with the key button in Settings › Accounts, or with `catmail account password`
  (`catmail identity password` for a sending address with its own login).

## 0.1.3 - 2026-12-05

- Rules sort the mail arriving in each account's inbox: by sender, recipient, subject,
  words, attachment or size, they archive it, mark it read, star it, move it to a folder
  (on Gmail, label it), or send it to Junk or Trash. Manage them in Settings › Rules or
  with `catmail rules`, create one from a message or a search, preview matching mail as
  you edit, and optionally apply a rule to mail already in the inbox.
- Blocking a sender or a whole domain (`@domain`) sends their mail to Junk in every
  account, from a message's toolbar, Settings › Rules, or `catmail block`.
- AI agents can draft rules over MCP and preview what they would take; a draft does
  nothing until you review and apply it in Settings › Rules or with `catmail rules apply`.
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
- On macOS, from this version on, the app comes back with its window after an update
  if it had one open.

## 0.1.1 - 2026-12-03

- The desktop app is shown in English, Chinese and Japanese.

## 0.1.0 - 2026-12-02

- First release.
