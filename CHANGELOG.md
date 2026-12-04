# Changelog

A release publishes the section under Unreleased as its notes, on the GitHub release, in
the apps' update window and in GNOME Software, and moves it under the new version's
heading. Write paragraphs and `- ` lists one level deep only: what the Flatpak's metadata
can show.

## Unreleased

- Rules sort the mail arriving in each account's inbox: by sender, recipient, subject,
  words (in the body too, which the server is asked about), attachment or size, they
  archive it, mark it read, star it, move it to a folder (on Gmail, label it), or send
  it to Junk or Trash. For now they are managed with `catmail rules`; the app's
  settings follow.
- Blocking a sender (`catmail block`) sends their mail, or a whole domain's, to Junk in
  every account.
- AI agents can draft rules over MCP and preview what they would take; a draft does
  nothing until you apply it (`catmail rules apply`).
- With a dark theme, mail with a few dark styles of its own is now recolored like other
  mail: its text was left near-black on the dark page, hard to read.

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
