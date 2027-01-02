<div align="center">
  <a href="https://catmail.yangkx.net/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="crates/catmail-frontend/assets/app-icon/catmail-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset="crates/catmail-frontend/assets/app-icon/catmail-light.svg" />
      <img src="crates/catmail-frontend/assets/app-icon/catmail-light.svg" alt="catmail" width="96" height="96" />
    </picture>
  </a>

  <h1>catmail</h1>

  <p>A fast, local-first, cross-platform email client written in Rust — desktop app (<code>catmail-gui</code>) and CLI (<code>catmail</code>) for Linux, macOS, and Windows.</p>

  <p>
    <a href="https://catmail.yangkx.net/">Website</a> ·
    <a href="https://catmail.yangkx.net/download/">Download</a> ·
    <a href="https://catmail.yangkx.net/guides/getting-started/">Docs</a> ·
    <a href="README.zh-CN.md">简体中文</a>
  </p>

  <p>
    <a href="https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml"><img src="https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
    <a href="https://github.com/yangkx1024/cat-mail/releases/latest"><img src="https://badgen.net/github/release/yangkx1024/cat-mail" alt="Release" /></a>
  </p>
</div>

## Features

### Lightweight

- **Native UI**: Built on [Native Shell](https://github.com/longbridge/nsh) (GTK 4 on Linux, AppKit on macOS, Win32 on Windows), with message bodies rendered in the system WebView (WebKitGTK, WKWebView, WebView2). No Electron, no bundled browser engine.
- **Local-first**: All data lives in a single local SQLite database so you can read, search, and organize offline. Message bodies are prefetched in the background within a daily budget (making unopened messages searchable locally, with automatic server search fallback for older mail), while large attachments are downloaded on demand.
- **Low-overhead background sync**: Closing the window releases window and WebView memory while continuing to sync in the background.

### Private & Secure

- **Credential isolation**: Passwords and OAuth refresh tokens stay in the system keyring and never enter SQLite; access tokens live only in memory. Passwords leave the keyring only into a backup you choose to encrypt with a passphrase.
- **Untrusted content isolation**: Email HTML and stylesheets are sanitized before display. The reader disables scripts and blocks network access via CSP; remote images are blocked by default and fetched through the engine (without cookies or `Referer`) only when you ask to show them.
- **Read-only by default**: Syncing and reading use `EXAMINE` and `BODY.PEEK` only without changing server state; "Mark messages as read when opened" can be turned off in Settings.
- **No silent resends**: If the connection drops before the server confirms delivery, the message is marked as unconfirmed (delivery may or may not have succeeded) and is never resent automatically—you choose whether to retry or mark it as sent.
- **Minimal trust surface**: TLS uses `rustls` exclusively (no OpenSSL or second crypto stack). `unsafe` is forbidden across all crates except for small OS-integration calls in the desktop frontend (AppKit, Win32, and memory release on Linux). Dependencies are audited weekly with `cargo deny`.

### Focused & Capable

- **Focused reading and writing**: Three-pane layout, unified folders across accounts, dedicated rich-text composer (with formatting and inline images), keyboard shortcuts, and in-app updates on Linux, macOS, and Windows.
- **Real-time notifications**: IMAP IDLE push for new mail, unread count in the system tray (menu bar and Dock on macOS), system notifications, and open at login.
- **Offline operation queue**: Flagging, moving, and deleting apply locally first and replay to the server via a persistent queue when online.
- **Search & organization**: Full-text search with CJK support, view filters, native Gmail label support, and multiple sending identities per account.
- **Terminal theme import**: Import color schemes directly from Alacritty, kitty, Ghostty, WezTerm, Windows Terminal, iTerm2, and more.
- **CLI & AI agents**: Full-featured `catmail` CLI with `--json` output for scripting, plus a built-in local MCP server (`catmail serve` or hosted in the desktop app) with per-token permission tiers and account scoping so AI agents can read, organize, draft, or send with confirmation.

> **Account sign-in**: Standard IMAP / SMTP password login (including app passwords for providers like Gmail, iCloud, QQ Mail, and NetEase Mail) works with any provider. Microsoft (Outlook.com, Microsoft 365) and Google (Gmail, Google Workspace) accounts also support browser-based OAuth 2.0 (`SASL XOAUTH2`); see the [OAuth design doc](docs/architecture/oauth.md).
> Google sign-in is limited to test users while Google's restricted-scope verification is in progress (connect Gmail with an app password in the meantime); some Microsoft 365 tenants may require admin consent until publisher verification completes.

## Usage

Downloads, installation guides, and documentation are on the project website ([English](https://catmail.yangkx.net/) · [简体中文](https://catmail.yangkx.net/zh-cn/) · [繁體中文](https://catmail.yangkx.net/zh-tw/) · [日本語](https://catmail.yangkx.net/ja/)):

- [Download](https://catmail.yangkx.net/download/), and install guides for [Linux](https://catmail.yangkx.net/install/linux/), [macOS](https://catmail.yangkx.net/install/macos/), and [Windows](https://catmail.yangkx.net/install/windows/)
- [Getting started](https://catmail.yangkx.net/guides/getting-started/): adding accounts and app passwords for common providers
- [Settings](https://catmail.yangkx.net/guides/settings/), [Themes](https://catmail.yangkx.net/guides/themes/), [Keyboard shortcuts](https://catmail.yangkx.net/guides/keyboard-shortcuts/)
- [Command line](https://catmail.yangkx.net/guides/command-line/): see [docs/architecture/cli.md](docs/architecture/cli.md) for `--json` schema and exit code details (in Chinese)
- [AI agents (MCP)](https://catmail.yangkx.net/guides/ai-agents/)
- [Where your data is](https://catmail.yangkx.net/guides/data-locations/), [FAQ](https://catmail.yangkx.net/guides/faq/)

## Building

- **Linux (Nix flake recommended)**: Flakes only see git-tracked files, so run `git add -N` on any new files first:

```sh
nix develop
cargo build --release           # outputs: target/release/catmail, target/release/catmail-gui
cargo nextest run --workspace   # cargo-nextest; `cargo test --workspace` runs the same tests, several times slower
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all
cargo deny check
```

Without Nix, install the `stable` toolchain specified in `rust-toolchain.toml` along with the GTK 4 and WebKitGTK 6.0 (2.42+) development packages (see [`.github/workflows/ci.yml`](.github/workflows/ci.yml) for package names).

- **macOS**: The flake has no macOS dev shell. Install the toolchain named in `rust-toolchain.toml` and `cargo-deny` and `cargo-nextest`, then run the `cargo` commands above directly (Xcode is also required to build `.dmg` packages).

- **Windows**: Install the MSVC toolchain named in `rust-toolchain.toml` and `cargo-deny` and `cargo-nextest`, then run the `cargo` commands above directly—no extra system libraries are needed.

To run protocol tests against a real Dovecot and mailpit (Linux, non-root):

```sh
nix develop .#testenv -c testenv/dovecot/run.sh   # run the printed export commands in another terminal, then:
cargo nextest run -p catmail-core dovecot::
```

## Contributing

Contributions are welcome. Contributors (including AI agents) should read [AGENTS.md](AGENTS.md) first.

- **Bug fixes and small improvements**: open a pull request directly.
- **New features and changes to existing behavior**: please open a feature request in the [issues](https://github.com/yangkx1024/cat-mail/issues) first and wait for a reply before writing the code. A few lines on what you'd like and why are enough. Not every feature fits catmail, and agreeing on the design first saves both of us the work of a pull request that can't be merged.
- **One change per pull request**: unrelated changes are easier to review, and to accept, on their own.

## Architecture

See [docs/architecture.md](docs/architecture.md) and [docs/architecture/](docs/architecture/) for the layering, design decisions, and subsystem specifications (in Chinese).

## License

Dual-licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
