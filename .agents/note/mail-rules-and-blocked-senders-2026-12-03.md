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
- **Codex 审查后补的**：条件只有字段名（`subject:`）时解析不出词，匹配会丢掉这个条件而全取，现在 `RuleCriteria::check`
  拒绝（`NoWords`）、`matching` 也不取；"不包含"要服务器的搜索覆盖到这一封（`WordsFound::asked`：到达时搜的 UID，预览
  和应用时搜索前就在被搜文件夹里有 UID 的），本地刚移进收件箱的不算；`Rules::apply` 在写事务里核对规则没被改、邮件还在
  收件箱；`sync_account` 末尾回放的结果并进报告，被拒绝时 `catmail sync` 失败；文件夹被删时草稿的 revision 加一；
  `replaces` 用复合外键；内容没变的 `update_rule_draft` 不加 revision；MCP 日志里条件的发件人、收件人也只记字数；
  `preview_rule` 同时给了 `rule` 和别的账户时拒绝；CLI `--json` 每条命令一个文档，`run` 报邮件封数（`RuleApplied`）。
  第二轮：日志里 `criteria` 下任何深度的字符串都只记字数（校验前记日志，结构不对的也一样）；`RuleApplied::messages` 定为
  匹配的封数（已读的再标已读也算），CLI 说 "Matched N message(s)"，不去统计实际改了几封。
  第三轮回头看是三个设计问题，各自在同一处补了三次：
  - **应用前先同步收件箱**（`sync::sync_one`）：三轮里最重的都是"本地状态过时"（本地移进来的、服务器上移走的、Gmail 上
    别处归档的，后者会把用户留下的信移进废纸篓，第二轮"回放会跳过"的结论在 Gmail 上不成立）。不再逐一补，而是让匹配从
    服务器此刻的收件箱出发；`activate_rule` 先同步再生效。预览不同步。
  - **动作全失效时拒绝应用**（`RuleProblem::NothingToDo`），不报"匹配 0 封"：计数口径固定为匹配封数，和预览一致。
  - **参数解析失败时日志的结果只记 `invalid arguments`**：前两轮补的都是 `arguments`，这次漏在 `outcome`，rmcp 的错误带着
    原值。对所有 MCP 工具生效（草稿的主题同样会漏），不再按结构补。
  第四轮是这三个设计各自的落实缺口：
  - 预同步被服务器拒绝（打不开"所有邮件"）不让 `sync_one` 失败，只记在报告里：现在查报告的 `error`，有就失败
    （`Error::FolderNotSynced`），`activate_rule` 也就不生效。
  - 预同步里到达规则入队的操作没人回放（一次性 CLI 只回放应用报告里的账户）：`sync_one` 像 `sync_account` 一样，有规则入队
    就再回放一次。放在 `sync_one` 而不是 CLI：所有一次性调用方都不留尾巴。
  - rmcp 的路由把参数解析错误包成工具的失败（`Ok`，`isError`），上一轮按 `Err(INVALID_PARAMS)` 拦的分支走不到（单元测试
    直接造了 `Err`，没经过路由）：结果改为只记 `done` / `asking the user` / `failed: <类别>`，不依赖 rmcp 怎么包；测试走真实
    HTTP 请求。
  第五、六轮：`sync_one` 是否再回放看同步的每个位置，而不只是被同步的那个（Gmail 同步 Trash 时"所有邮件"里到达规则入队
  的）。预同步回放的结果先是按字段从 `FolderSyncReport` 往外搬（`error`、`ops_failed`），每轮漏一个（普通 IMAP 只带入
  收件箱的计数）：根源是那份报告为打开文件夹设计、按文件夹计数，而 CLI 判成败用账户级的 `ReplayReport`。改为交出整份
  账户级报告（`sync_one_replayed`、`RuleApplied::replayed_first`），CLI 总是回放规则的账户再 `ReplayReport::add` 进去；
  草稿被拒绝以后面那次为准（会再存一次），改动被拒绝相加（已撤销、不再试）。`replayed_first` 的类型是只含可相加计数的
  `ReplayCounts`，不是 `ReplayReport`：后者的 `pending`、`drafts_failed`、`error` 在预同步里总是空的，直接调用
  `apply_rule` 的前端会误读。
- **`/code-review` 之后**：普通 IMAP 上别的客户端（或服务器不给新 UID 时 catmail 自己）把信移回收件箱，信拿到新 UID，规则
  和屏蔽会再跑一次，把用户救回来的信又移走。先做了"投递时间早于游标读出时的本地时间（`folders.uidnext_at`，余量 10 分钟）
  就不算到达"，又换掉：要拿本地时钟比服务器的时间，偏差超过余量会漏处理新信，余量之内（被规则移走几分钟后就救回来，最常见的
  情形）又认不出。改为看账户里别的文件夹有没有 Message-ID 和 INTERNALDATE 都相同的一封（MOVE、COPY 保留投递时间；再投递
  一次的有自己的时间），只比服务器给的值、不碰时钟，认不出时退回原来的行为。同一轮：`preview_rule` 对不成立的条件报错而非
  "0 封"；屏蔽跳过没有域名的发件人、一个都屏蔽不了时报错；MCP 日志里规则的名字也只记字数。服务器索引晚于投递时"不包含"
  的误判没验证，记在 #462。
- **Windows 上 CLI 的主线程栈设为 8 MiB**（`catmail-cli/build.rs`）：debug 构建里 clap 建整棵命令树就要约 1 MiB，
  main 上已需 0.9–1 MiB，加了 `rules` 等子命令后超过 Windows 默认的 1 MiB，CI 里 `catmail --help` 也栈溢出
  （0xC00000FD）。与 macOS、Linux 的 8 MiB 对齐，而不是去压 clap 的栈用量。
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
- MCP 日志按参数路径放行收发件人，去掉 `criteria` 的例外（#460）；`Failed` 带结构化的错误类别，日志不再从文字开头解析（#461）。
