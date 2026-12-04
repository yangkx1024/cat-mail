# 邮件规则与屏蔽：引擎、CLI、MCP

- 日期：2026-12-03
- 类型：功能（规则的第一个 PR；GUI 在下一个）

## 背景

参考 Gmail 的过滤器和屏蔽，做只在本地执行的规则（每个账户一份）和全局共用的屏蔽列表；MCP 只能起草规则，用户在
catmail 里 Apply 才生效。项目已发布（0.1.x），表结构走新的迁移。设计见 `docs/architecture/rules.md`。

## 决策

**到达时执行**

- **在 `sync::fetch_new` 存下新邮件的那个事务里执行**：屏蔽、规则、`new_mail` 在同一个写闭包里，界面不闪，通知和后台预取
  都不碰被规则处理掉的信。放弃拆成两个事务（未整理的邮件会闪现，崩溃后规则不再跑）。规则在这个写闭包里读：取正文要一会儿，
  期间用户停用、改了的按改后的执行。
- **到达**与新邮件同一套条件（UID 不小于同步前的 UIDNEXT、在 INBOX），去掉"未读"：首次同步、UIDVALIDITY 改变都不跑规则。
  移回收件箱的不算：账户里别的文件夹有 Message-ID 和 INTERNALDATE 都相同的一封（MOVE、COPY 保留投递时间），只比服务器给的
  值。先做过"投递时间早于游标读出时的本地时间"，放弃：要拿本地时钟比服务器时间，余量之内（最常见的"刚被移走就救回来"）又
  认不出。已发送、草稿不算"别的文件夹"：发给自己的信，已发送那份 Message-ID 相同，投递时间多半同一秒。
- **字词在本地匹配，先取正文**：写闭包之前，在已打开文件夹的连接上取规则可能读的正文（`prefetch::ahead`），与邮件头一起
  存下、进 FTS，规则只对本地索引匹配。原先到达时对每条规则发 `UID SEARCH UID <到达的> <词>`，放弃：#462 实测 Gmail、
  Outlook.com 没有索引延迟，但 Exchange 只接受 US-ASCII 的搜索（#463），Gmail 按整词、QQ 无视 `TEXT`、Coremail 不能搜，
  同一条规则在到达时和预览时结果不一致。开着预取时这些正文本来就要取，只是提前；没开也取，用默认预算和大小上限。
- **只取可能用得上的正文**：在会回滚的写事务里（`Db::rolled_back`，SAVEPOINT）存下邮件头，挑出到达的、发件人没被屏蔽的，
  用去掉字词的条件跑同一个 `matching`（`Rules::reading_bodies`）。放弃在内存里另写一套头部匹配（与 FTS 的切词、去变音符
  对不齐）。只有账户有读正文的规则时才试算。
- **取不到时从严**：拒绝这一封、预算用完，这封只看邮件头，"不包含"不匹配（它多是保护某些邮件的）。服务器说超限或连接断了：
  已取的照样存下、规则照样执行，然后同步失败，预取暂停一天。
- **到达时按行查索引**：`matching` 对到达的几封用 `EXISTS (… MATCH … AND rowid = m.id)`（10 万封实测每个条件 3 ms →
  0.2 ms，这在写事务里）；收件箱预览仍用 `IN (SELECT rowid …)`。预览、执行、应用是同一个函数，复用搜索的 FTS 表达式。
- **一次性的同步不留尾巴**：`sync_account`、`sync_one` 有规则入队时再回放一次（看同步的每个位置：Gmail 同步 Trash 也同步
  "所有邮件"）；后台同步靠 `announce` 唤醒回放。不改成"有排队就回放"：开头失败的会再失败一遍。

**规则的语义**

- **合并**：标记和 Gmail 标签取并集；去向（归档、移到文件夹、垃圾邮件、删除）按顺序第一条为准，Gmail 上归档也算去向，
  两种账户结果一致（`RuleOutcome::add`）。落到 `PendingOps` 现有的操作，与用户手动做完全一样。屏蔽先于规则。
- **有动作做不了的规则整条不执行**（目标文件夹被删、账户没了 Archive / Junk / Trash；`Rule::doable`，`ActionGone`）：
  只做其余的更糟，"移到 Shopping + 标已读"会把信留在收件箱标成已读，也不通知。应用时同样拒绝，而不是报"匹配 0 封"。
  `folder_lost` 用触发器置位：删文件夹的路径不止一条。
- 条件只有字段名（`subject:`）或只有标点（`$$$`，索引里没有它）时拒绝（`NoWords`）：匹配会丢掉这个条件，取得比写的多。
  只有空白才算没填。

**应用到已有的邮件**

- **先同步收件箱**（`sync::sync_one`）再匹配：本地状态过时是审查里反复出现的根源（Gmail 上别处归档的会被移进废纸篓）。
  预同步失败不应用（`FolderNotSynced`），`activate_rule` 也不生效；预览不同步。
- 匹配仍问服务器（`search::for_rule`，收件箱里多半没有正文）：不借用搜索框的 `on_servers`（每个文件夹只留 1000 封、出错
  当没找到），每个文件夹都答复才算数；"不包含"要服务器的搜索覆盖到这一封（`WordsFound::asked`）。
- `Rules::apply` 在写事务里核对规则没被改、邮件还在收件箱。计数是匹配封数（`RuleApplied`）；预同步回放的结果交出整份
  账户级计数（`ReplayCounts`），不按字段从 `FolderSyncReport` 往外搬（每轮漏一个）。

**屏蔽、草稿、MCP**

- 屏蔽精确比较地址，不走 FTS；跳过没有域名的地址；不能屏蔽自己（任何账户、身份的地址及所在的域），否则发给自己的信都进
  垃圾邮件。Gmail 上移进 Spam 等于报告垃圾邮件，比 Gmail 自己的屏蔽重，接受并写进文档。
- 草稿：`proposed_by` 是令牌名（令牌没有别的标识；同名的新令牌接手旧草稿，不为此改令牌文件的格式），`revision` 每次修改
  加一（内容没变不加，文件夹被删时加），`activate_rule` 只认用户看到的 revision；每个令牌在每个账户最多 20 份（agent 只能
  撤回自己的，共用上限时一个占满别的就只能等用户）；`replaces` 用复合外键。审核以条件和动作为准，agent 起的名字只作次要信息。MCP 只能起草、改、撤回自己的草稿，没有生效、删除、屏蔽的工具。
- MCP 日志里条件的字符串、规则名只记字数；结果只记 `done` / `asking the user` / `failed: <类别>`，不依赖 rmcp 怎么包错误。
- **Windows 上 CLI 的主线程栈设为 8 MiB**（`catmail-cli/build.rs`）：加了 `rules` 等子命令后 debug 构建的 clap 超过默认的
  1 MiB，`catmail --help` 栈溢出。

## 方案

- `catmail-types`：`rule.rs`（`RuleSpec::check`、`Rule::doable`、`RuleOutcome`、`BlockedSender`、`RulePreview`），
  `Event::RulesChanged` / `BlockedChanged`，`FolderSyncReport::sorted`。
- `catmail-store`：`0002_rules.sql`，`ops/rules.rs`（`Rules::run` / `reading_bodies` / `apply` / 草稿 / 屏蔽），
  `messages/matching.rs`，`Messages::arrived` / `at_uids`，`Db::rolled_back`。放在 `ops/` 下是为 deslop 的目录宽度。
- `catmail-proto`：按文字搜索搬到 `imap/session/text_search.rs`，对照搜索合成 `ignores_text`。
- `catmail-core`：`sync/rules.rs`（要不要试算、要取哪些正文），`body/prefetch.rs` 的 `ahead` / `Ahead`，`body::fetch` 改为按
  UID 和大小，`client/rules.rs`（门面），`fetch_new` 的接入。
- CLI：`catmail rules …`、`block` / `unblock` / `blocked`；MCP：`list_rules`、`preview_rule`、起草三件套。
- 验证：store 的规则测试；`tests/sync/rules.rs` 的集成测试（到达、屏蔽、Gmail、草稿、预览、移回收件箱、Coremail 上中文词
  不发 SEARCH、正文被拒绝或超限、只取规则可能读的正文、同步期间停用、发给自己的信、不能屏蔽自己；`tests/sync.rs` 超过
  2000 行，照 `tests/dovecot/` 拆成目录，`tests/` 下条目数不变）；CLI 和 MCP 的测试与工具快照；fmt、clippy、rustdoc、
  deslop 全过。

## 待做

- GUI：Settings › Rules、审核对话框、"Filter messages like this" / "Block sender"、读信区提示、新草稿的 toast。
- MCP 日志按参数路径放行收发件人（#460）；`Failed` 带结构化的错误类别（#461）。
