# 没有 UIDPLUS 时，目标都不在了就不发 EXPUNGE

- 日期：2026-12-07
- 类型：修复

## 背景

`Session::uid_delete` 先 `UID STORE +FLAGS.SILENT (\Deleted)` 再清除；没有 UIDPLUS 的服务器只有整个邮箱的
`EXPUNGE`。目标 UID 一个都不在时 `STORE` 什么都没做，`EXPUNGE` 照发，清掉的全是别的客户端标了 `\Deleted` 的邮件
（#494）。

复现：服务器没有 UIDPLUS，邮箱里有别人标了 `\Deleted` 还没清除的邮件，回放一个目标已经不在的删除。这种回放以前就
可能出现（做完了、本地那一行还没删就崩溃；另一个客户端先清除了），完整备份让它更常见：快照带着 `pending_ops`，
原机器备份之后把删除做完，恢复后同一个操作再回放一次。

## 决策

- 用 `UID SEARCH UID <set>` 问目标还在不在，不看 `STORE` 的回应：`uid_store` 发的是 `.SILENT`，没有回应可数；
  去掉 `.SILENT` 也不可靠，邮件已经带着 `\Deleted` 时（上次回放标了之后断线）服务器回不回 `FETCH` 没有保证。误判成
  "都不在"会跳过 `EXPUNGE`：本地已删、服务器上还在，比现在的问题更糟。
- 查询放在 `STORE` 之前，一封都不在就直接返回；只在没有 UIDPLUS 时多这一次往返。
- 只剩一部分还在时照旧 `EXPUNGE`，和每个没有 UIDPLUS 的客户端一样。
- 判断放在 `uid_delete` 里，草稿副本的两处删除（`sync/ops.rs`）不用各自处理。
- 在五家真实服务器上只读地看过（QQ、Gmail、163、iCloud、Outlook）：都有 UIDPLUS，所以这条路只有别的服务器会走；
  `UID SEARCH UID` 对不存在的 UID 在 QQ、Gmail、163 上都返回空，一个在一个不在时只返回在的那个。

## 方案

- `crates/catmail-proto/src/imap/session.rs`：`uid_delete` 在没有 UIDPLUS 且 `uid_search_uids` 为空时返回。
- 测试（`crates/catmail-proto/tests/imap_session.rs`）：
  `a_delete_of_messages_already_gone_expunges_nothing_without_uidplus`，别人标了 `\Deleted` 的邮件在回放之后
  还在，`STORE` 和 `EXPUNGE` 都没有发；还剩一封时照旧。不修时失败。原有的
  `copies_and_deletes_without_move_or_uidplus` 的命令记录里多了一条 `UID SEARCH UID 1`。
- 文档：`backup.md` 里"要么什么也碰不到"后面的例外改成现在的做法，`op-queue.md` 的删除一条补上这次查询。
