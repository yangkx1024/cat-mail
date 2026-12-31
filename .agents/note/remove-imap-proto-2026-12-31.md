# Remove imap-proto

- Date: 2026-12-31
- Type: refactor

## Background

#598 的第三步。连接层已经跑在自己的解析器上（#600），imap-proto 只剩测试里的对照：每条响应同时交给两个解析器，读得不一样就 panic。假服务器和 Dovecot 的测试带着这个对照跑过两个 PR，没有再发现分歧。

留着它的代价：依赖固定在 imap-proto main 的一个 commit 上（它的 0.18.0 一直没有发版），所以要有 `[patch.crates-io]`，`deny.toml` 要为这个 git 仓库开一个口子（#130）。

## Decisions

- **对照整个删掉，不留成可选的。** 它检查的是“和 imap-proto 读得一样”，而我们已经有意在几处读得不一样（`INTERNALDATE NIL`、不带 `IMAP4rev1` 的 CAPABILITY、不认识的响应码、`ESEARCH`）。以后解析器再改，对照只会要求加更多例外。
- **语料留下，合成一份。** `corpus.rs` 原来分两份：imap-proto 读得了的，和它读不了的。没有了对照，这个区分不再有用处，合成 `RESPONSES`。文件开头仍然写明大部分响应来自 imap-proto 的测试和它的许可证。
- **#130 关闭。** 它等的是 imap-proto 0.18.0 发版，现在不需要了。

## Implementation

- 删除 `crates/catmail-proto/src/imap/parse/check.rs` 和 `parser-check` feature（`catmail-proto` 和 `catmail-core` 的 dev-dependencies 不再打开它）。
- 根 `Cargo.toml`：去掉 `imap-proto` 和 `[patch.crates-io]`。`deny.toml`：`allow-git` 清空。`Cargo.lock` 里 imap-proto 随之去掉（nom 还有别的依赖在用）。
- `connection.rs` 直接调用 `parse::parse`，原来包着对照的那一层函数去掉。
- `docs/architecture/protocol.md` 的“为什么自己写”一节改成现状。
- 验证：全工作区测试、clippy、rustdoc、korsai、`cargo deny check`。
