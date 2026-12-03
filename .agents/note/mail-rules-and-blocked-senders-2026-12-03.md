# 邮件规则与屏蔽：引擎、CLI、MCP

- 日期：2026-12-03
- 类型：功能（规则的第一个 PR；GUI 在下一个）

## 背景

参考 Gmail 的过滤器和屏蔽，做只在本地执行的规则（每个账户一份）和全局共用的屏蔽列表；MCP 只能起草规则，用户在
catmail 里 Apply 才生效。项目已发布（0.1.x），表结构走新的迁移。设计见 `docs/architecture/rules.md`。

## 决策

- **在 `sync::fetch_new` 存下新邮件的那个事务里执行**：屏蔽、规则、`new_mail` 在同一个写闭包里，界面不闪，通知和
  后台预取都不碰被规则处理掉的信。到达的判断与新邮件相同（UID 不小于同步前的 UIDNEXT、在 INBOX），去掉"未读"，
  所以首次同步、UIDVALIDITY 改变都不跑规则。
- **正文问服务器**：写闭包前，对每条含字词的规则在已打开的文件夹上 `UID SEARCH CHARSET UTF-8 UID <到达的> <词>`
  （`Session::uid_search_text_in`，带对照搜索识别无视文字的服务器）。不能搜、出错的服务器只用本地结果；致命错误让同步
  失败重来。服务器给的 UID 在闭包里一次查询换成行（`Messages::at_uids`），与本地 FTS 合并（`WordsFound`）。
- **没答复时"不包含"从严**：`WordsFound::not` 为 `None`（服务器没答复、`--local` 预览）时，正文没下载的邮件不匹配。
  "不包含"多是保护某些邮件的，没问到就动手会把它要放过的移走；"包含"没答复只是少匹配，照旧。
- **预览、应用不借用搜索框的 `on_servers`**：它每个文件夹只留最新 1000 封、出错当作没找到，对搜索无害，对规则却会
  多动邮件。改用 `search::for_rule`：共用连接与逐文件夹搜索，不截断，每个文件夹都答复才算数。
- **到达时按行查索引**：`matching` 对到达的几封用 `EXISTS (… MATCH … AND rowid = m.id)`，不把全库含常见词的邮件
  列一遍（10 万封实测每个条件 3 ms → 0.2 ms，这在同步的写事务里）；收件箱预览仍用 `IN (SELECT rowid …)`。
- **到达时的服务器搜索先只记耗时**：逐条一问一答，通知要等它们。按邮件头预筛（保存点里试算）或流水线等日志显示常超
  1 秒再做；放弃了在内存里另写一套头部匹配（与 FTS 的切词、去变音符对不齐会漏处理）和拆成两个事务（未整理的邮件会闪现，
  崩溃后规则不再跑）。
- **与搜索同一套匹配**：`Messages::matching` 复用 FTS 表达式（`fts::all_of` / `any_of`），预览、执行、应用到已有邮件是
  同一个函数。
- **合并**：标记和 Gmail 标签取并集，去向按顺序第一条（`RuleOutcome::add`）；落到 `PendingOps` 现有的操作，与用户手动
  做完全一样。屏蔽先于规则。
- **一次性的同步不留尾巴**：`sync_account` 末尾有规则入队（`sorted > 0`）时再回放一次；后台同步靠 `announce` 唤醒回放。
  不改成"有排队就回放"：开头回放失败的会在同一次同步里再失败一遍。
- **`folder_lost` 用触发器**：删文件夹的路径不止一条，`BEFORE DELETE ON folders` 不会漏。
- **草稿**：`proposed_by` 是令牌名，`revision` 每次修改加一，`activate_rule` 只认用户看到的 revision；每账户最多 20 份
  （`TooManyRuleDrafts`，类别 `OverLimit`）。这些检查都只在引擎里，MCP 只传令牌名。MCP 的起草在整理层级，只能动自己的
  草稿，别的都是 `not_found`；没有生效、删除、屏蔽的工具。

## 方案

- `catmail-types`：`rule.rs`（`RuleSpec::check`、`rule_folders`、`RuleOutcome`、`BlockedSender`、`RulePreview`），
  `Event::RulesChanged` / `BlockedChanged`，`FolderSyncReport::sorted`。
- `catmail-store`：`0002_rules.sql`，`ops/rules.rs`（`Rules::run` / `apply` / 草稿 / 屏蔽），`messages/matching.rs`，
  `Messages::arrived` / `at_uids`。
- `catmail-proto`：`uid_search_text_in`；按文字搜索整个搬到 `imap/session/text_search.rs`（`session.rs` 超过 2000 行），
  两处对照搜索合成 `ignores_text`。
- `catmail-core`：`sync/rules.rs`（到达时问服务器），`client/rules.rs`（门面和它的实现），`fetch_new` 的接入；集成测试
  在 `tests/sync.rs` 末尾（`tests/` 不能再多一个文件）。
- 为 deslop 的目录宽度：store 的规则放在 `ops/rules.rs`（规则替用户做的就是本地改动、进同一个队列），而不是 `src/` 下多一个文件。
- CLI：`catmail rules …`、`block` / `unblock` / `blocked`；MCP：`list_rules`、`preview_rule`、起草三件套。
- 验证：store 的规则测试（含"不包含"没答复不匹配）、`tests/sync.rs` 的六个集成测试（到达、屏蔽、Gmail、草稿、预览问
  服务器）、CLI 和 MCP 的测试与工具快照；fmt、clippy、rustdoc、deslop 全过。

## 待做

- GUI：Settings › Rules、审核对话框、"Filter messages like this" / "Block sender"、读信区提示、新草稿的 toast。
