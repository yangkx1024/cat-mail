# catmail — Agent Guide

catmail is a cross-platform email client in Rust (Linux, macOS and Windows).
A UI-independent engine exposes a single `MailClient` facade; the `catmail` CLI and the
`catmail-gui` desktop app (Native Shell: GTK 4 on Linux, AppKit on macOS, Win32 on
Windows) are peer
frontends on top of it.

- Project overview: [README.md](README.md) ([简体中文](README.zh-CN.md))
- Architecture and the reasoning behind it: [docs/architecture.md](docs/architecture.md)
  holds the layering and the cross-cutting design; each subsystem's details live in
  [docs/architecture/](docs/architecture/). Read the relevant document before changing a
  subsystem, and update it when a design decision changes. Keep `architecture.md` high
  level: implementation details go in the subsystem documents.

## Contributing from outside the project

If you are preparing a pull request for someone who is not the maintainer, check before
writing code that the change was agreed on. A bug fix or a small improvement can go straight
to a pull request. A new feature, or a change to how something already behaves, needs a
feature request in the issues and the maintainer's reply first; if there is none, stop and
tell the person you are working for to open one. Keep each pull request to one change.

## Build and test

On Linux the toolchain comes from the Nix flake. Run cargo through it:

```sh
nix develop -c cargo nextest run --workspace
nix develop -c cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" nix develop -c cargo doc --workspace --no-deps
nix develop -c cargo fmt --all
nix develop -c cargo deny check   # after changing dependencies
```

Flakes only see git-tracked files: `git add -N` new files before `nix develop`.

Tests run with [cargo-nextest](https://nexte.st) (`.config/nextest.toml`), here and in CI:
a process per test, several at once. `cargo test --workspace` runs the same tests several
times slower, as catmail-gui's window tests then wait for each other. One test:
`cargo nextest run -p catmail-core <part of its name>`.

The flake has no macOS shell. On macOS run cargo directly (the same commands without
`nix develop -c`), with the toolchain `rust-toolchain.toml` names (rustup picks it up) and
`cargo-deny` and `cargo-nextest` installed; the GUI needs nothing else.

Before reporting work as done, `cargo fmt`, `clippy -D warnings`, `cargo doc` with
`-D warnings` and the full test suite must pass. Say so explicitly if any of them could
not be run.

Module structure is checked by [`korsai`](https://github.com/PfauLabs/korsai) (in the Nix
dev shell; on macOS the standalone bundle of the release `ci.yml` pins, from its releases
page; it brings its own compiler): `korsai check --baseline .korsai-baseline.json` checks
the host's OS, and CI runs it for macOS, Linux and Windows, as code behind another OS's
`cfg` isn't compiled otherwise (macOS from a Linux runner, with `--target`, like its
Clippy and Rustdoc: only the tests run on a macOS runner). `[workspace.metadata.korsai]` in `Cargo.toml` names the
rules that run: the module structure ones (module cycles, tangles, field leaks, wide
directories, long files) and a number of others (duplicated functions, needless clones,
locks held across `.await`, blocking calls in async code, code only tests reach, and so on). The
baseline holds the debt that was there when the check was introduced, on every OS; a new
finding fails CI.
Fix it in the design rather than shuffling code until the warning disappears—consider
which layer each module belongs to, why other code needs a type's fields or a module's
functions, and what narrower interface could hide them. Don't add new findings to the
baseline. When a fix removes an entry, delete it from the file by hand:
`--write-baseline` would keep only the host's findings.

The project website (`website/`, Astro + Starlight, deployed to Cloudflare; see
[docs/architecture/packaging.md](docs/architecture/packaging.md#网站)) has its own shell:

```sh
cd website
nix develop ..#website -c npm ci
nix develop ..#website -c npm run check
nix develop ..#website -c npm run build   # dist/; `npm run dev` serves it while you edit
```

CI (`.github/workflows/ci.yml`) runs clippy, rustdoc and the tests on Linux, macOS and
Windows for every pull request and for `main`. All code, the desktop app's included, must build
and pass on all three: put platform-specific code behind `cfg`, and don't assume Unix
paths or file semantics in code or tests. `nix.yml`
checks `flake.nix` formatting (`nix fmt`) and the dev shells. `audit.yml` runs
`cargo deny` against `deny.toml` (advisories, license allowlist, banned TLS/crypto crates,
crates.io and the git repositories listed one by one) on pull requests, `main` and weekly; an advisory that doesn't affect us is
ignored there with a reason, never by loosening the check. `website.yml` audits, checks and
builds the website when `website/` changes (`ci.yml` and `audit.yml` skip those changes), and
deploys it from `main`.

## Crates and layering

`types ← store, proto ← core ← cli / gui`, `html ← proto, core`, `core ← frontend ← gui`, and `core ← mcp ← cli, frontend`

| Crate | Role |
|---|---|
| `catmail-types` | Domain types. Pure data: no IO, no async |
| `catmail-store` | SQLite schema, migrations, repositories, content-addressed `BlobStore`. Synchronous |
| `catmail-proto` | IMAP (our own command encoding, connection driver and response parser), SMTP, MIME adapters; remote images over HTTP; OAuth sign-in and token endpoints; Microsoft Graph for an account's addresses |
| `catmail-html` | Sanitizing message HTML and stylesheets, plus post-sanitization transforms for readers (image rewriting, dark-mode recoloring, plain-text extraction). Pure functions, no IO |
| `catmail-core` | Engine, services, runtime bridge, secrets, the `MailClient` facade |
| `catmail-cli` | The `catmail` binary |
| `catmail-gui` | The `catmail-gui` desktop binary, on Native Shell (nsh): GTK 4 and WebKitGTK on Linux, AppKit and WKWebView on macOS, Win32 and WebView2 on Windows; message bodies in a web view |
| `catmail-frontend` | Toolkit-independent desktop logic: settings and themes; view models and actions (sidebar, message list, reader, composer, rules, outbox, login forms, display formats); event-driven refresh rules; and OS integration models (single instance, tray menu and unread count, notification text, background residency and quit flow, open at login, and the GUI-hosted MCP server thread) |
| `catmail-mcp` | The tools AI agents call over MCP, their tokens (a file in the config directory, not the database), and the Streamable HTTP server on a local address that runs them; hosted by whichever process holds the engine (`catmail serve`, the app). See [docs/architecture/mcp.md](docs/architecture/mcp.md) |
| `catmail-testkit` | Fake IMAP and SMTP servers with fault injection, a fake OAuth token endpoint and Graph; dev-dependency only (and `catmail-core`'s `test-support` feature, which only tests turn on) |

Frontends depend on `catmail-core` only; it re-exports the types they need. Desktop logic that
no UI toolkit needs goes in `catmail-frontend`, not in `catmail-gui`: its tests build and
run without GTK, WebKit or nsh, and the crate boundary keeps toolkit types out of the
models. `catmail-gui` holds the views and the shell around them (nsh's `run_app` and its
root: the windows, quitting; what runs on the toolkit's main thread); see
[docs/architecture/gui.md](docs/architecture/gui.md) and its roadmap, `crates/catmail-gui/ROADMAP.md`, which marks the nsh workarounds with ⚠️.

Before changing `catmail-gui`, read the vendored nsh skills in
`crates/catmail-gui/.claude/skills/` (`nsh-design-guides` holds the Design Guides, `nsh`
the Coding Guides; see their `README.md` for the upstream commit and what doesn't apply
to an app with a `main` of its own).

Protocol behaviour is tested against `catmail-testkit`'s fake servers (every OS) and a real
Dovecot (`testenv/dovecot/run.sh`, run by the Linux CI test job; IMAP, and SMTP submission relaying to a
mailpit sink). New sync or protocol behaviour gets a
fake-server test, with a fault injected if the change is about recovering from one.
Window behavior is tested headless in `catmail-gui`'s `src/tests/` (nsh-testing running
the app's root and its windows against the same fake servers); see
[docs/architecture/testing.md](docs/architecture/testing.md#gui).

## Rules that are easy to break

- **Runtime bridge.** Public `MailClient` methods must stay executor-agnostic: run work on
  the engine runtime (`Runtime::run` / `run_blocking`) and await the handle. Never call
  `tokio::spawn` or block on tokio from frontend code; the GUI's main loop (GTK's,
  AppKit's) and nsh's view threads are not tokio.
- **Database access** goes through `Store::read` / `Store::write`. Everything that must be
  atomic (a local change plus its `pending_ops` row; a new UIDVALIDITY with the deletion
  of the folder's messages and its cursor) happens inside one `write` closure. Sync
  commits each batch of fetched messages on its own and writes the folder's cursor last,
  in a later transaction: the cursor promises that everything below it is stored. Never call back into the `Store` from inside
  a `read` or `write` closure (one write connection: a nested write deadlocks, a nested
  read misses the uncommitted change).
- **Events** are emitted after the commit from inside the engine task that made the
  change—never inside a `write` closure (subscribers could read uncommitted state), and
  never after an `.await` in the caller's future (the caller might drop the future
  mid-await and lose the event).
- **A message row is one server message.** It has exactly one location, a (folder,
  UIDVALIDITY, UID), and its own flags. On a standard IMAP account every selectable mailbox
  is a location: copies in two folders are two messages, never merged by Message-ID (it can
  be missing or repeated). On a Gmail account (`X-GM-EXT-1` with All Mail listed) a row is one `X-GM-MSGID`, located
  in All Mail, Trash or Spam; every other mailbox is a label (`message_labels`), never another
  row. See [docs/architecture/labels.md](docs/architecture/labels.md). On Gmail, ops run in
  the message's location and a move between labels is a label change (the engine decides
  what an action does: `MovePlan`). Never set `\Deleted` in a label's mailbox (Gmail
  expunges at once, taking off only that label), except to delete a draft's copy.
- **UIDs are only valid within one UIDVALIDITY.** Anything persisted that refers to a
  remote UID also stores the folder and its UIDVALIDITY, and is checked before use.
- **Account-owned references** use composite `(id, account_id)` foreign keys; where that is
  impossible (`ON DELETE SET NULL`), the repository verifies that the referenced row belongs
  to the same account.
- **Secrets** never go into SQLite. Account creation writes the keyring entry before the
  row; removal deletes the row (`RETURNING secret_key`) before the keyring entry.
- **Blob GC** may only delete unreferenced blobs older than the grace period
  (see `BlobStore` docs). A new `*_blob_hash` column must be added to
  `Db::blob_references` (a test enumerates them), or GC deletes what it points to.
- **Reading never changes the server.** Sync and bodies use EXAMINE and `BODY.PEEK`
  only. Changes to messages go through the operation queue (`pending_ops`, replayed
  under SELECT after checking UIDVALIDITY), never straight to the server.
- **Outbox sends are never repeated behind the user's back.** Commit the outbox entry as
  `unknown` using `write_durable` *before* sending the final dot of SMTP DATA (a plain
  commit could be lost on power loss); once `unknown`, only the user may move the entry out
  of it. Failures before that commit can retry safely because the server discards
  incomplete DATA transactions; failures while saving to Sent only retry the Sent upload
  without resending. Increment the attempt count before each APPEND to Sent so any retry
  checks Sent first.
- **One engine per data directory**, enforced by the lock file. Don't add code paths that
  open the database without going through `MailClient`.
- **A window's state** in `catmail-gui` is `shell::local::<T>()`, never nsh's `global`: every
  window renders from the app's one nsh engine, so a global is shared by the main window and
  every composer, and outlives the window.
- **UI design.** Avoid unnecessary secondary labels and descriptions; let the layout do the
  explaining.

## Migrations

Migrations live in `crates/catmail-store/migrations/`. The project has shipped (0.1.0),
so migrations are append-only: never modify a released file (`0001_init.sql` is one); a
schema change is a new numbered file, listed in `MIGRATIONS` in `catmail-store/src/lib.rs`.

## Conventions

- Rust 2024 edition; `thiserror` in libraries, `anyhow` only in binaries; `tracing` for logs.
- Unit tests sit next to the code (`#[cfg(test)] mod tests`). There are no doc tests
  (`doctest = false` in each library crate): an example in a doc comment isn't compiled,
  so test what it shows in a unit test. A bug fix comes with a test
  that fails without the fix.
- Match the surrounding code's comment density and naming. Comments explain *why*.
- In doc comments, format items compiled only on specific OSes (behind `cfg`) as inline code
  (`` `app_icon` ``) rather than intra-doc links (`[app_icon]`): unresolved links fail
  `rustdoc` on other platforms.
- Pin new dependencies in the root `[workspace.dependencies]` and reference them with
  `.workspace = true`.
- Project documentation (`docs/`) is written in Chinese; `README.md` is in English
  with a Chinese version in `README.zh-CN.md`; code, comments, commit messages and this file
  are in English.
- Keep all eight website locales in sync: English (root), Simplified Chinese (`zh-cn/`),
  Traditional Chinese (`zh-tw/`), Japanese (`ja/`), Korean (`ko/`), Spanish (`es/`),
  French (`fr/`), and German (`de/`). English is authoritative, and the
  privacy policy must stay true to what the code does because Google reviews it. Write each
  Chinese and Japanese paragraph on a single line (line breaks render as spaces between
  characters). Keep copy inside each locale's pages rather than shared components—place home
  and download page copy in page frontmatter, and UI strings in
  `website/src/content/i18n/<lang>.json`.

## Change notes

Every **feature implementation, refactor, or bug fix** leaves a short Markdown record in
`.agents/note/`, committed together with the change it describes. Trivial edits (typos,
formatting, dependency bumps with no code change) don't need one.

**File name:** a short English summary title of the committed change, kebab-case, followed
by the date (`YYYY-MM-DD`, the day of the change):

```
.agents/note/<summary-title>-<YYYY-MM-DD>.md
.agents/note/split-messages-per-mailbox-2026-10-18.md
.agents/note/fix-orphaned-keyring-entry-on-account-removal-2026-10-21.md
```

If a file with that name already exists for the same day, extend the title rather than
overwrite it.

**Content** — brief, using this template:

```markdown
# <Title>

- Date: YYYY-MM-DD
- Type: feature | refactor | fix

## Background

Why the change is needed: the requirement, the symptom or what triggered it (for a bug, how
to reproduce it).

## Decisions

The choices made, and the alternatives considered and rejected, with the reasons.

## Implementation

What changed, the key points, the main files involved, and how it was verified (new tests,
manual checks).
```

Keep it to what a future reader needs to understand the change; the diff holds the
details. Read related notes in `.agents/note/` before working on an area that has them.
