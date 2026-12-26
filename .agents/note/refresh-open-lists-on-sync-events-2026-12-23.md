# 同步事件刷新所有已打开的列表

- 日期：2026-12-23
- 类型：修复

## 背景

在 Drafts 列表（单账户或合并/分组草稿）打开时，其他客户端发送或删除服务器 Drafts 文件夹里的草稿，后台同步已经更新本地数据库，但列表仍显示旧草稿，必须切换文件夹或重启才消失。账户组重构把 `Place::folders` 的 `Place::Drafts` / `Place::UnifiedDrafts` 分支改成了空列表，`shown_folders` 因而不含服务器的 Drafts 文件夹，`MessagesChanged { folder }` 事件只刷新侧栏，不触发列表重新读取。

同一轮重构还丢了其他 “交叉文件夹/账户” 列表的刷新规则：`AccountAdded` / `AccountRemoved` / `FoldersChanged` 不再刷新草稿和发件箱列表，统一星标（`UnifiedFolder::Role(Flagged)`）也不再响应任意文件夹的 `MessagesChanged`。

## 决策

- `Place::folders` 为草稿位置返回作用域内账户的服务器 Drafts 文件夹，与 `main` 上 `Place::Drafts` 的行为一致；这样 `shown_folders` 既用于选中位置时按需同步，也用于 `Refresh::after` 判断列表是否需要刷新。`Outbox`、`Pinned`、`Smart` 仍返回空列表。
- `Refresh::after` 显式区分“跨所有文件夹”的来源（搜索、Pinned、Smart、统一星标）和“跨账户”的来源（包括草稿、发件箱）；前者任意 `MessagesChanged` 都刷新列表，后者在账户或文件夹变化时刷新列表。
- `Place::Outbox` 仍不返回文件夹，列表状态由 `OutboxChanged` 和账户变化刷新。

## 方案

- `crates/catmail-frontend/src/mailbox/mod.rs`：`Place::folders` 对 `Place::Drafts` 与 `Place::UnifiedDrafts` 返回对应账户（受自定义分组限制）的 Drafts 角色文件夹，并新增单元测试覆盖单账户、无 Drafts 文件夹、全局合并和分组范围。
- `crates/catmail-frontend/src/mailbox/refresh.rs`：更新刷新表并补充单元测试：草稿文件夹 `MessagesChanged`、统一星标任意文件夹变化、草稿/发件箱在账户或文件夹变化时同时刷新侧栏和列表。
- `crates/catmail-gui/src/tests/drafts.rs`：新增回归测试，打开 Drafts 后从服务器删除草稿并同步，断言列表中的该行消失。
- 验证：`cargo test -p catmail-frontend --lib mailbox::`、`cargo test -p catmail-gui drafts`；完整 `fmt`、`clippy`、`doc`、`test` 检查。
