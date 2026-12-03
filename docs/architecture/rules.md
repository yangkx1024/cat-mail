# 规则与屏蔽

[← 架构](../architecture.md)

> 状态：引擎、CLI、MCP 已实现；GUI（Settings › Rules、审核对话框、菜单入口、读信区提示）待做。参考 Gmail 的过滤器（Filters）
> 和屏蔽（Block），只在本地执行。

## 目标

- **规则**（每个账户各自一份）：新邮件到达时，按用户写的条件自动归档、标已读、加星标、移到文件夹 / 加标签、移到垃圾邮件或
  移到废纸篓。
- **屏蔽**（所有账户共用一份）：屏蔽一个发件人（或一个域）之后，它发到任何账户的新邮件都直接进垃圾邮件。
- 规则可以**从搜索建**（"用这次搜索建规则"）、**从一封邮件建**（"过滤类似的邮件"），生效时可以**同时作用于收件箱里已有的**
  匹配邮件。
- **AI agent 可以经 MCP 起草规则**，用户在 catmail 里看过预览、手动点 Apply 才生效，见[agent 起草的规则](#agent-起草的规则)。
- 离线、关着 catmail 的时候到的信，下次同步时照样处理。

不做：

- **服务器端规则**（Sieve、Gmail 的设置 API、Outlook 的收件规则）。只做本地规则：一套实现到处都能用，不为各家服务器各写
  一份、各申请一遍权限。代价见[代价](#代价)。
- **自动转发、自动回复**：在背后替用户发信，与[发信绝不在背后重复](../architecture.md#发信绝不在背后重复)同一个顾虑，
  还会把邮件内容交给第三方；误写或被诱导写错的规则代价太大。
- **永久删除**：规则的"删除"只移到废纸篓。
- Gmail 的"标为重要""分类"：catmail 没有这些概念。

## 和 Gmail 的对照

| Gmail | catmail |
|---|---|
| 条件：From、To、Subject、Has the words、Doesn't have、Size、Has attachment | 相同，见[条件](#条件)；正文不在本地时问服务器 |
| 动作：Skip the Inbox、Mark as read、Star it、Apply the label、Delete it、Never send it to Spam、Forward it to、Mark as important、Categorize | 归档、标已读、加星标、移到文件夹（普通账户）/ 加标签（Gmail）、移到垃圾邮件、移到废纸篓；"永不进垃圾邮件"在第二期；不转发 |
| 所有匹配的过滤器都执行，没有顺序 | 规则有顺序：标记和标签取并集，**去向**按顺序第一条生效（普通 IMAP 上一封邮件只能在一个地方） |
| Also apply filter to matching conversations | 生效时可选"同时应用到收件箱里匹配的 N 封" |
| Create filter（从搜索）、Filter messages like these（从邮件） | 相同 |
| Block "sender"：每个账户各自的列表，之后的邮件进垃圾邮件，读信时提示"已屏蔽"，可取消 | 所有账户共用一份列表；另外把当前这封移到垃圾邮件 |
| 过滤器在服务器上，任何客户端都看到结果 | 在 catmail 的引擎里执行，见[代价](#代价) |
| 导入 / 导出 XML | 第二期：导入 / 导出，含 Gmail 的 `mailFilters.xml` |
| — | agent 起草，用户审过才生效 |

## 在哪里执行

### 引擎，在存下新邮件的那个事务里

规则由引擎执行（[规则在引擎，措辞在前端](../architecture.md#规则在引擎措辞在前端)），不在 GUI 里：CLI 的 `catmail watch`、
`catmail serve` 和 GUI 托管的引擎行为一致，以后的 IPC 前端也不必再抄一遍。

时机是同步拉取新邮件（`sync::fetch_new`）的每一批。写闭包之前，有条件含字词的规则时，先在同一条连接上（文件夹已打开）
问服务器这一批里 UID 不小于游标的邮件有没有这些词（见[条件](#条件)）；然后在写闭包里：

1. `Messages::upsert` 存下这一批。
2. 挑出**到达**的邮件（见下节）。
3. 屏蔽：发件人被屏蔽的移到垃圾邮件，不再参与规则。
4. 规则：按顺序对剩下的求值这个账户**生效中**的规则（草稿不执行），合并出每封邮件要做的改动。
5. 用 store 现有的本地操作（`set_flags`、`archive_messages`、`move_messages`、`label_messages`、`delete_messages`）做本地
   效果并写 `pending_ops`，与用户手动操作走同一条路；命中的规则累计次数。
6. 再挑 `new_mail`：被规则移出收件箱、标了已读的不再算新邮件（`UNREAD_IN_INBOX` 的条件本来就排除它们），被屏蔽的发件人
   的也不算（没有 Junk 的账户上它们留在收件箱）。

同步报告里每个文件夹多一个 `sorted`：被规则处理或因屏蔽移走的到达邮件数。

放在同一个事务里，邮件和规则的改动同时可见：界面不会先在收件箱里闪一下再消失；通知不会提醒被规则处理掉的信；后台预取只
认领 `new_mail`，被屏蔽、进了垃圾邮件的信也不会马上去下载正文。提交后照常发 `MessagesChanged`（含规则改到的文件夹，
`Touched` 给出）、`PendingOpsChanged`。

后台同步的 INBOX 步骤（IDLE 唤醒后）也走 `fetch_new`，所以新邮件一到就处理。

### 哪些算到达

与[新邮件](background.md#新邮件)同一套条件，只去掉"未读"：

- 同一 UIDVALIDITY 下、UID 不小于同步前游标里 UIDNEXT 的、这次新插入的行；
- 在 INBOX 里（Gmail：在"所有邮件"里、带 INBOX 标签）。

由此：

- **首次同步、UIDVALIDITY 改变、重建数据库、Gmail 模式切换都不跑规则**：绝不会因为重新同步而把几千封旧邮件突然搬走。
  已有的邮件只由用户明确要求时处理（[已有的邮件](#已有的邮件)）。
- **关着 catmail 时到的信**仍在游标之上，下次同步照样处理；用户已在别的设备上把它移出收件箱的，不在 INBOX，不处理。
- **已读的也处理**：规则是用户事先说好的意图，在手机上先读过一封不改变它该去哪里。
- Gmail 自己的过滤器已经在服务器上跑过，跳过收件箱的信不算到达，catmail 的规则不碰它。
- 只看收件箱，不看已发送、垃圾邮件（"永不进垃圾邮件"要看垃圾邮件的到达，见[分期](#分期)）。

### 回放与失败

规则写的是普通的 `pending_ops`，所以离线可用、被拒绝时撤销（邮件回到收件箱，op 标为 `failed`，用户在待同步的改动里看得到）。

- 后台同步：写完 op 后 `Engine::wake`，INBOX 步骤结束就回放，与用户操作相同。
- `sync_account`（CLI 的 `catmail sync`）：回放在同步开头，规则在其后才入队；同步末尾有规则入队的话再回放一次，一次性的命令
  不留尾巴。
- 规则的目标文件夹已不存在（服务器上被删）：这条规则的该动作跳过，规则标为**失效**（见[存储](#存储)），界面提示；其余规则、
  其余动作照常。

### 代价

- 只有 catmail 在跑（或下次启动同步）时才生效；手机等其他客户端可能先看到、先通知。
- 两台机器各开一个 catmail、规则相同时，两边都执行。动作都是幂等的（已移走的那边找不到它，标签已加的不再变），结果一样。
  规则存在各自的数据库里，不在机器之间同步；第二期的导入导出解决搬家。

## 条件

| 字段 | 匹配 | 说明 |
|---|---|---|
| 发件人 | From 的姓名和地址 | 可写几个，逗号分开，任一匹配即可（"这几个人发来的"） |
| 收件人 | To 和 Cc | 同上 |
| 主题 | Subject | |
| 包含字词 | 主题、发件人、收件人、正文 | 正文不在本地时问服务器，见下 |
| 不包含字词 | 同上 | 有任一词就不匹配 |
| 有附件 | `has_attachments` | 到达时由 BODYSTRUCTURE 粗略判断 |
| 大小 | `RFC822.SIZE` 大于 / 小于 | |

填了的字段都要满足；一个字段里的几个词也都要满足（发件人、收件人的逗号除外）。至少要有一个条件。

- **与搜索同一套匹配。** 条件编译成 `SearchTerm`，在同一个事务里对到达的几封跑 `messages_fts` 的查询
  （`Messages::matching(Candidates, &criteria, &WordsFound)`），复用 `Messages::search` 构造 FTS 字符串的代码（CJK 双字
  切分、整词、忽略大小写），不另写一套匹配。规则的预览就是这次查询换成账户的收件箱（`Candidates::Inbox`）；GUI、CLI 和 MCP
  的预览是同一个函数。
- **正文问服务器。** 到达时只有邮件头，正文要等预取（不一定开着、受每日预算限制），所以"包含字词""不包含字词"除了本地的
  FTS（邮件头，以及已下载的正文），还问服务器：每条含字词的规则一次 `UID SEARCH CHARSET UTF-8 UID <到达的 UID> <词>`
  （`Session::uid_search_text_in`，与[问服务器](storage.md#问服务器)同一套翻译：Gmail 的 `X-GM-RAW`、QQ 邮箱的拆分），
  "不包含"每个词各问一次。服务器找到的 UID 换成行（`WordsFound`）：包含字词是"本地找到或服务器找到"，不包含是"本地和服务器
  都没找到"。这些搜索一问一答，新邮件通知要等它们：每批记一条日志（"asked the server about rules' words in arriving
  mail"，规则数、搜索次数、耗时）。常常超过 1 秒的话，再考虑先按邮件头条件在保存点里试算、只问可能匹配的邮件，或把搜索
  一起发出（流水线）。
  - 不能按文字搜的服务器（Coremail，`accounts.searches_text`）、无视文字的服务器（对照搜索也全中）、这次搜索出错（非致命
    错误）：这条规则只用本地的结果。连接断了之类的致命错误照常让这次同步失败，下次重来。
  - 没得到答复时两种字词不对称："包含"只看本地，少匹配几封无害；"不包含"在正文没下载的邮件里无从确认，这些邮件**不匹配**
    （`WordsFound::not` 为 `None`，只取 `body_state = 'full'` 的）。"不包含"多半是用来保护某些邮件的，没问到就动手，
    可能把它要放过的邮件移走。所以在不能按文字搜的服务器上，带"不包含"的规则只处理正文已下载的邮件。
  - 预览和应用到已有邮件同样问服务器（`search::for_rule`，限定在收件箱）。它与搜索框的 `search::on_servers` 共用连接和
    逐个文件夹搜索，但不截断（搜索框每个文件夹只留最新 1000 封），并且要每个文件夹都答复了才算数：规则漏掉的邮件
    会被它处理，搜索漏掉的只是少显示。预览可以只看本地（CLI 的 `--local`），用于离线，没得到答复的规则同上。
- 发件人可以伪造。规则只管整理，不做安全判断；"永不进垃圾邮件"之类会放行邮件的动作要另想（第二期）。

## 动作

| 动作 | 普通账户 | Gmail |
|---|---|---|
| 跳过收件箱（归档） | 移到 Archive（`MovePlan`；没有 Archive 的账户不提供，`MovePlan::can_archive`） | 去掉 `\Inbox` |
| 标为已读 | `+\Seen` | 同左 |
| 加星标 | `+\Flagged` | 同左 |
| 移到文件夹 / 加标签 | 移到一个文件夹 | 加一个标签；与"跳过收件箱"一起就是移动 |
| 移到垃圾邮件 | 移到 Junk | 移到 `\Junk` 位置 |
| 删除 | 移到 Trash（`DeleteMode::OnlyToTrash`，从不永久删除） | 移到 `\Trash` 位置 |

**合并。** 按顺序对每封到达的邮件求值所有生效中、启用的规则，命中的都执行：

- 标记（已读、星标）和 Gmail 的标签取并集；
- **去向**（普通账户的归档、移到文件夹；两种账户的垃圾邮件、删除）一封邮件只能有一个，按规则顺序第一个生效，之后的忽略。
  Gmail 上归档和加标签不改变位置，与其他标签动作一样取并集。
- 第一期没有"命中后停止处理后面的规则"：顺序已经决定了去向，暂时用不着。

动作落到哪些 op 由引擎决定（`MovePlan`、`DeleteMode`），与用户在界面里做同样的事完全一致，前端判断哪些动作可选也用同样的
函数（例如账户没有 Archive、Junk 时不提供对应动作）。

## 屏蔽

- **所有账户共用一个地址列表**：任何账户到达的邮件，From 里任一地址在列表中，就移到那个账户的垃圾邮件，并且不再跑规则
  （否则一条"移到某文件夹"的规则会把它移出来）。多账户的客户端里屏蔽一个垃圾发件人，用户希望到处生效。
- 条目是完整地址或 `@域名`（只匹配这个域本身，子域另写），存小写，比较不分大小写。
- **精确比较地址，不走 FTS**：`from_json` 里的地址与列表比，FTS 的 `from:bob` 会匹配 "Bob Smith"。
- **没有垃圾邮件文件夹的账户**：邮件留在收件箱，不悄悄改成删除；只是不跑规则、不算新邮件（不通知），读信区照样提示已屏蔽。
  几乎所有服务器都有 Junk，这是少见的情况。
- **屏蔽时**把当前这封移到它所在账户的垃圾邮件：用户正看着它、想让它消失。收件箱里同一发件人的其他邮件不动，与 Gmail 相同。
- **读信区**：发件人被屏蔽的邮件（不论在哪个账户、哪个文件夹）头部显示"已屏蔽此发件人"和"取消屏蔽"；取消屏蔽不移回邮件。
- 屏蔽只由用户做（GUI、CLI）：agent 不能屏蔽，也不能起草屏蔽，见下文。
- 与 Gmail 网页版自己的屏蔽列表互不相通（IMAP 看不到它）。
- 与"标为垃圾邮件"的区别：后者只移这一封（Gmail 会据此学习）；屏蔽管的是以后的。

## 已有的邮件

规则生效时（用户自己新建保存，或 Apply 一份草稿），对话框显示收件箱里有几封匹配，可勾选"同时应用到这 N 封"，默认不勾：

- **只取收件箱。** 去向类的动作作用于已发送、归档等文件夹会把那里的邮件搬走，不是用户写规则时想的。
- 一次批量，走同一条操作队列（回放按目标分组合并，一批几千封也只是几条命令），之后对这个账户回放。
- 只在生效的那一刻由用户决定，不是规则的属性：agent 起草时不能替用户勾上。

## agent 起草的规则

规则是持久的自动化：一封带提示注入的邮件可以诱导 agent 写下"把银行的来信都删掉"，此后每一封都静默生效，比一次性的移动
危险得多。所以 agent 只能**起草**，规则要用户在 catmail 里看过、手动 Apply 才生效，与发信的确认同一个思路
（[MCP / 发信的确认](mcp.md#发信的确认)），只是确认在 catmail 里而不在 agent 的客户端里：规则不急，用户总会回到 catmail，
而 agent 的客户端里的确认可以被 agent 那一端伪造或诱导用户随手点过。

### 规则的状态

一条规则是**草稿**（`draft`）或**生效中**（`active`）；生效中的还可以停用（`enabled = 0`）。

- 草稿从不执行，也不参与"去向按顺序"的排序。
- 草稿可以是新规则，也可以是对一条生效中规则的**修改**（`replaces`）：Apply 时替换那一条，位置不变；被替换的规则在此期间被用户
  删除的话，草稿随之删除（它要改的东西没了）。
- 草稿记下是哪个令牌起草的（`proposed_by`，令牌的名字）和 `revision`（每次修改加一）。
- 用户在 GUI 里新建、编辑的规则直接保存为生效中，不经过草稿：用户自己就是确认的人。

### MCP 工具

| 工具 | 层级 | 做什么 |
|---|---|---|
| `list_rules` | 只读 | 令牌范围内账户的规则：生效中的和草稿，带条件、动作、状态、命中次数 |
| `preview_rule` | 只读 | 给一组条件（或一条规则、草稿的 id），返回账户收件箱里匹配的最新几封（与 `search` 相同的摘要，至多 50 封）和总数；正文问服务器 |
| `draft_rule` | 整理 | 新建一份草稿；`replaces` 可指向一条生效中的规则 |
| `update_rule_draft` | 整理 | 改自己起草、还没 Apply 的草稿 |
| `discard_rule_draft` | 整理 | 丢掉自己起草的草稿 |

- 起草放在**整理**层级：草稿本身什么也不改，能整理邮件的 agent 起草规则不比它当场移动邮件更危险；生效与否由用户决定。
- **只能动自己的草稿**：`update_rule_draft`、`discard_rule_draft` 只认 `proposed_by` 是这个令牌的，别的令牌的、生效中的规则都
  当作不存在（`not_found`），与[账户范围](mcp.md#工具与权限)的做法相同。agent 不能删除、停用、调整顺序、Apply 任何规则，
  也没有屏蔽的工具。
- **范围**：账户、目标文件夹必须在令牌的范围内；动作对这个账户不可用（没有 Archive、Junk）时拒绝，与 GUI 的判断是同一个函数。
- **上限**：每个账户最多 20 份等待审核的草稿，多了拒绝（引擎的 `TooManyRuleDrafts`，类别 `OverLimit`，MCP 答
  `over_limit`），不让失控的 agent 把审核列表塞满。
- 答复里说明草稿要用户在 catmail 里 Apply 才生效，agent 可以如实转告用户，而不是以为已经生效。
- 改动照常记日志（令牌、工具、规则 id、结果）；条件里的字词不进日志，按 `tools::logged` 的规则换成字数。

### 在 catmail 里 Apply

- **提示**：有新草稿时（`Event::RulesChanged`）主窗口弹一个 toast："〈令牌名〉 proposed a rule · Review"；Settings › Rules 的
  顶部列出等待审核的草稿，侧栏的设置入口带一个计数。
- **审核对话框**和编辑对话框是同一个，多出：
  - 是谁起草的（令牌名）；
  - 修改已有规则时，改了哪些（条件、动作逐项对照旧的）；
  - 收件箱里匹配的数量和"Show"（在主窗口列表里看这些邮件），"同时应用到这 N 封"默认不勾；
  - 移到废纸篓、垃圾邮件这类动作醒目显示；
  - 按钮：Apply、Discard，用户也可以先改再 Apply（改过就是用户自己的规则）。
- **确认的就是生效的**：对话框读出草稿时记下 `revision`，`MailClient::activate_rule(id, revision, apply_to_existing)` 只在
  草稿没被 agent 改过时生效，否则 `Conflict`，对话框重新读出新内容让用户再看一遍。
- **只在 GUI 里**：`catmail serve` 托管引擎时 CLI 打不开同一个数据目录（[一个数据目录一个引擎](../architecture.md#每个数据目录一个引擎)），
  所以没有 GUI 的机器要停下 `catmail serve`，用 `catmail rules drafts` / `catmail rules apply ID` 审核。CLI 的 apply 同样
  先打印完整的规则和匹配数，再要求输入 `y`。

## 存储

项目已发布，表结构只能追加迁移：`crates/catmail-store/migrations/0002_rules.sql`。

```sql
-- Rules that sort mail arriving in an account's INBOX, and the senders blocked in every
-- account (catmail_types::rule; docs/architecture/rules.md).

-- An account's rules: the active ones, run in `position` order on arriving mail while
-- enabled, and the drafts an AI agent proposed, which never run until the user activates
-- them.
CREATE TABLE rules (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    state         TEXT    NOT NULL DEFAULT 'active', -- active | draft
    -- Order among the account's active rules; NULL for a draft.
    position      INTEGER,
    name          TEXT    NOT NULL DEFAULT '',
    enabled       INTEGER NOT NULL DEFAULT 1,
    criteria_json TEXT    NOT NULL CHECK (json_valid(criteria_json)), -- RuleCriteria
    actions       INTEGER NOT NULL, -- RuleActions::bits
    -- The folder to move to (standard account) or the label to add (Gmail). Same-account
    -- only; checked by the repository (SET NULL rules out a composite FK). When the
    -- folder is deleted, rules_folder_deleted clears it and sets folder_lost: the rule
    -- skips that action until it is given another.
    folder_id     INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    folder_lost   INTEGER NOT NULL DEFAULT 0,
    -- A draft's: the MCP token that drafted it, and the active rule of the same account
    -- it would replace (the draft goes with that rule).
    proposed_by   TEXT,
    replaces      INTEGER REFERENCES rules(id) ON DELETE CASCADE,
    -- Bumped by each change of a draft: activating it names the revision the user saw.
    revision      INTEGER NOT NULL DEFAULT 0,
    hits          INTEGER NOT NULL DEFAULT 0,
    last_hit_at   INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK (state IN ('active', 'draft')),
    CHECK ((state = 'draft') = (position IS NULL)),
    CHECK (state = 'draft' OR (proposed_by IS NULL AND replaces IS NULL))
) STRICT;

CREATE INDEX rules_account ON rules (account_id, state, position);
CREATE INDEX rules_folder ON rules (folder_id) WHERE folder_id IS NOT NULL;
CREATE INDEX rules_replaces ON rules (replaces) WHERE replaces IS NOT NULL;

-- Before the folder goes, while the rules still name it: whichever path deletes it
-- (sync finding it gone, the user deleting it, the account's mode changing).
CREATE TRIGGER rules_folder_deleted BEFORE DELETE ON folders BEGIN
    UPDATE rules SET folder_id = NULL, folder_lost = 1 WHERE folder_id = old.id;
END;

-- Senders whose mail arriving in any account goes to its Junk folder.
CREATE TABLE blocked_senders (
    address    TEXT PRIMARY KEY, -- lowercase; 'a@b.c', or '@b.c' for the whole domain
    blocked_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT, WITHOUT ROWID;
```

- `folder_lost` 由触发器 `rules_folder_deleted` 在文件夹的行删除前置位：删文件夹的路径不止一条（同步发现服务器上没了、用户
  删除、账户的模式切换），触发器不会漏掉哪一条。重命名的文件夹 id 不变，规则照常；服务器上删了又建的同名文件夹是新的 id，
  规则仍是失效，要用户重新选（不按名字自动接上，名字可能已是另一个文件夹）。失效的规则只跳过移动 / 加标签，其余动作照常。
- `replaces` 只指向同一账户的生效中规则，由 repository 检查。
- 条件存成 JSON（`RuleCriteria`，`catmail-types`）而不是拆成列：字段以后会加（正文、List-Id），也不在 SQL 里按条件查规则。
- 命中次数和时刻在规则执行的同一个事务里更新，设置里每条规则旁边显示"上次命中"，规则写错时用户有迹可循。
- 规则变化时发 `Event::RulesChanged { account }`，屏蔽列表变化时发 `Event::BlockedChanged`（不属于某个账户）。

## 门面 API

```rust
MailClient::rules(Option<AccountId>) -> Vec<Rule>             // 生效中的（按顺序）和草稿
MailClient::rule(RuleId) -> Rule                              // 一条，生效中的或草稿；没有则 RuleNotFound
MailClient::create_rule(account, RuleSpec) -> Rule            // 用户新建，直接生效；RuleSpec::check 校验动作对这个账户可用
MailClient::update_rule(RuleId, RuleSpec) -> Rule
MailClient::set_rule_enabled(RuleId, bool) -> Rule
MailClient::delete_rule(RuleId)
MailClient::reorder_rules(account, Vec<RuleId>)
MailClient::preview_rule(account, RuleCriteria, limit, ask_servers) -> RulePreview  // 收件箱里匹配的最新几封，和总数；没有条件时 InvalidInput
MailClient::apply_rule(RuleId) -> ChangeReport                // 应用到收件箱里已有的

// agent 的草稿（MCP 调用，带令牌名）
MailClient::draft_rule(account, RuleSpec, proposed_by, replaces: Option<RuleId>) -> Rule
MailClient::update_rule_draft(RuleId, proposed_by: String, RuleSpec) -> Rule
MailClient::discard_rule_draft(RuleId, proposed_by: String)   // 用户丢掉草稿用 delete_rule
MailClient::activate_rule(RuleId, revision, edited: Option<RuleSpec>, apply_to_inbox) -> (Rule, Option<ChangeReport>)

MailClient::blocked_senders() -> Vec<BlockedSender>
MailClient::block_sender(MessageId) -> ChangeReport           // 加入列表并把这封移到垃圾邮件
MailClient::block_address(String) -> bool
MailClient::unblock_address(String) -> bool
```

`RuleCriteria::from_search` 把搜索框的文字（`from:`、`to:`、`subject:`、其余字词）对到字段，供"用这次搜索建规则"。

类型在 `catmail-types`（`rule.rs`：`Rule`、`RuleSpec`、`RuleState`、`RuleCriteria`、`RuleActions`、`RuleOutcome`、
`BlockedSender`），repository 在 `catmail-store/src/ops/rules.rs`（执行 `Rules::run`、`Rules::apply`）和
`catmail-store/src/messages/matching.rs`（`Messages::matching`），到达时向服务器问字词在 `catmail-core/src/sync/rules.rs`（由
`sync::fetch_new` 调用），门面和它在引擎上做的事在 `catmail-core/src/client/rules.rs`。
"只能动自己的草稿""草稿数量上限"这些规则在引擎里，MCP 只把令牌名传进来。

## 前端

### GUI

- **Settings › Rules**（新的一页）：
  - 顶部是等待审核的草稿（有的话），每行：起草的令牌、规则摘要、Review。
  - 按账户分组的生效中规则；每行：名称（没有名字时用条件的摘要）、动作的摘要、开关、上次命中；拖动排序；失效的规则带警告图标。
  - 最后是"已屏蔽的发件人"（所有账户共用），每行一个"取消屏蔽"，可手动添加地址或 `@域名`。
- **编辑 / 审核对话框**：

  ```text
  ┌ Rule ─────────────────────────────────────────────┐
  │ Proposed by claude-desktop · changes "Newsletters" │   ← 只有审核草稿时
  │ Account   [ me@gmail.com           ▾]             │
  │ From      [ news@shop.example                    ] │
  │ To        [                                      ] │
  │ Subject   [                                      ] │
  │ Has words [                                      ] │
  │ Doesn't   [                                      ] │
  │ Size      [greater than ▾] [    ] [MB ▾]  ☐ Has attachment
  │ ───────────────────────────────────────────────── │
  │ ☑ Skip the Inbox   ☑ Mark as read   ☐ Star        │
  │ ☐ Label  [ Shopping ▾]   ☐ Spam   ☐ Trash         │
  │ ───────────────────────────────────────────────── │
  │ 23 messages in Inbox match        [Show]          │
  │ ☐ Also apply to them                              │
  │                 [Discard] [Cancel] [Apply / Save] │
  └───────────────────────────────────────────────────┘
  ```

  "Label" 在普通账户上是 "Move to"。改条件时预览的计数随之更新（与搜索框一样等输入停顿）；"Show" 在主窗口的列表里显示这次
  搜索。哪些动作可选、哪些互斥（归档与移到文件夹、垃圾邮件、删除只能选一个去向）由 `catmail_frontend` 的规则模型按引擎的
  函数给出。审核修改已有规则的草稿时，与旧规则不同的字段标出来。
- **入口**：邮件的右键和更多菜单加"Filter messages like this…"（预填发件人地址）与"Block 〈发件人〉"（确认后屏蔽并移到垃圾
  邮件）；搜索框的菜单加"Create rule from search"；有新草稿时的 toast。
- **读信区**：被屏蔽的发件人显示一行"You blocked this sender · Unblock"。

模型（表单、校验、摘要的措辞、互斥规则、草稿与旧规则的对照）放在 `catmail-frontend`（`settings::rules`），视图在 `catmail-gui`。

### CLI

```text
catmail rules [list] [--account A]          列出生效中的和草稿
catmail rules add --account A --from … --archive --read [--folder F] [--apply-to-inbox]
catmail rules edit ID … / rm ID / mv ID --to N / enable ID / disable ID
catmail rules run ID                         应用到收件箱里已有的
catmail rules preview --account A --from … [--local]   收件箱里匹配的
catmail rules drafts                         等待审核的草稿
catmail rules apply ID [--apply-to-inbox] [--yes] / discard ID
catmail block ADDRESS / unblock ADDRESS / blocked
```

`--json` 照 [CLI](cli.md) 的约定。

## 分期

1. **第一期**：规则（上表的条件和动作，正文的字词问服务器）、全局屏蔽、应用到收件箱里已有的、CLI；MCP 的 `list_rules`、
   `preview_rule`、起草三件套（已实现）。Settings › Rules、审核对话框、菜单和搜索框的入口、读信区提示（GUI，下一个 PR）。
2. **第二期**：
   - "永不进垃圾邮件"：同时看垃圾邮件文件夹的到达，命中的移回收件箱；要想清楚伪造发件人的问题（至少要求 DKIM 对齐的
     `Authentication-Results`，这要多拉一个邮件头）。agent 起草的草稿里，这类放行邮件的动作要更醒目。
   - 条件加 List-Id（多拉 `LIST-ID` 头），配合退订。
   - 导入 / 导出（JSON，及 Gmail 的 `mailFilters.xml`）；导入的规则先成为草稿，逐条审核。

## 测试

假 IMAP 服务器（`catmail-testkit`）上：

- 匹配的新邮件到达：本地立即归档 / 移动 / 加标签 / 标已读，回放到服务器；`NewMail` 不含被移走、标已读的；后台预取不认领它们。
- 首次同步、UIDVALIDITY 改变、Gmail 模式切换时不跑规则；中断后重来不重复执行（已存下的行不再插入）。
- 多条规则：标记取并集，去向按顺序第一条；屏蔽先于规则，命中后规则不再执行。
- 屏蔽对每个账户都生效；没有 Junk 的账户上邮件留在收件箱、不通知。
- 草稿不执行；`replaces` 的草稿 Apply 后替换旧规则、位置不变；旧规则被删时草稿随之删除。
- `activate_rule` 的 revision 对不上时 `Conflict`；草稿数量上限。
- 服务器拒绝规则的移动：邮件回到收件箱，op 为 `failed`。
- 目标文件夹被删除：规则标为失效、其余动作照常；重命名不影响。
- Gmail（假服务器的 `X-GM-EXT-1`）：归档是 `-X-GM-LABELS \Inbox`，加标签是 `+X-GM-LABELS`，垃圾邮件是 MOVE 到 `\Junk`。
- 字词只在正文里、正文没下载：服务器找到，规则照样生效；预览同样找到，`--local` 的预览找不到。
- "不包含"的词服务器没答复（`--local` 的预览、到达时搜索出错）：正文没下载的邮件不匹配。
- `apply_rule` 只动收件箱里的；`preview_rule` 与执行的匹配是同一个函数。
- CJK 条件（`季度报告`）与搜索的匹配一致。

MCP（`catmail-mcp` 的 `src/tests/`）：层级（整理以下的令牌看不到起草工具）；别的令牌的草稿、生效中的规则对 `update_rule_draft`、
`discard_rule_draft` 是 `not_found`；范围外的账户、文件夹；工具列表与 schema 的快照。

GUI 的规则页、审核对话框（草稿被改后 Apply 得到重新读出）、右键菜单在 `catmail-gui` 的 `src/tests/` 里测（见[测试](testing.md#gui)）。
