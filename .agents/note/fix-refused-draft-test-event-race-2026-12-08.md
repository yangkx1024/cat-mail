# 修复被拒草稿测试的事件竞态

- 日期：2026-12-08
- 类型：修复

## 背景

main 在 #502 合并后的 CI（Ubuntu）上 `background_sync_uploads_a_refused_draft_again_only_once_it_changes`
失败：断言新邮件同步期间收到 0 个 `DraftsChanged`，实际收到 1 个。

上传一轮（`draft_sync::upload`）在 `run` 里提交草稿的 `upload_error`，但 `DraftsChanged` 要等整轮结束才发。
测试轮询数据库看到错误后立即订阅事件，可能赶在这条事件发出之前订阅，于是把拒绝本身的事件算到了新邮件同步头上。
在 `run` 返回后、发事件前插入 300 ms 延迟可稳定复现。

## 决策

只改测试。事件在提交之后、由做出改动的引擎任务发出，符合事件规则；一轮结束时合并发一次是有意为之，不改引擎。

## 方案

`crates/catmail-core/tests/drafts.rs`：在创建草稿前订阅，等到创建和拒绝各自的 `DraftsChanged`（共两条）后再确认
`upload_error` 已存，然后才进入新邮件阶段计数。用上述注入的延迟验证：修改前失败，修改后通过。
