# 规则与屏蔽

[← 架构](../architecture.md)

> 状态：第一期（引擎、CLI、MCP、GUI）已实现。参考 Gmail 的过滤器（Filters）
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
| 条件：From、To、Subject、Has the words、Doesn't have、Size、Has attachment | 相同，见[条件](#条件)；到达时先取正文再匹配 |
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
取下这一批里规则要读的到达邮件的正文（见[条件](#条件)）；然后在写闭包里：

1. `Messages::upsert` 存下这一批，连同取下的正文（`prefetch::Ahead::store`：正文、附件、FTS 索引）。
2. 挑出**到达**的邮件（见下节）。
3. 屏蔽：发件人被屏蔽的移到垃圾邮件，不再参与规则。
4. 规则：按顺序对该账户**生效中**且已启用的规则依次匹配（草稿不执行），合并出每封邮件要做的改动。规则列表在这个写事务内部重新读取：同步开始时读的那份只用来判断要不要提前拉正文，因为拉正文需要一段时间（离线几天后的同步往往有很多批），这期间如果用户删掉、停用或修改了规则，执行时会按改后的最新规则生效。这与草稿 Apply 时校验 `revision` 是同一个原则：最终执行的永远是用户此刻看到的规则。
5. 用 store 现有的本地操作（`set_flags`、`archive_messages`、`move_messages`、`label_messages`、`delete_messages`）做本地
   效果并写 `pending_ops`，与用户手动操作走同一条路；命中的规则累计次数。
6. 再挑 `new_mail`：被规则移出收件箱、标了已读的不再算新邮件（`UNREAD_IN_INBOX` 的条件本来就排除它们），被屏蔽的发件人
   的也不算（没有 Junk 的账户上它们留在收件箱）。

同步报告里每个文件夹多一个 `sorted`：被规则处理或因屏蔽移走的到达邮件数。

放在同一个事务里，邮件和规则的改动同时可见：界面不会先在收件箱里闪一下再消失；通知不会提醒被规则处理掉的信；后台预取只
认领 `new_mail`，被屏蔽、进了垃圾邮件的信也不会马上去下载正文（规则要读的正文同样不取被屏蔽的，见[条件](#条件)）。提交后
照常发 `MessagesChanged`（含规则改到的文件夹，`Touched` 给出）、`PendingOpsChanged`。

后台同步的 INBOX 步骤（IDLE 唤醒后）也走 `fetch_new`，所以新邮件一到就处理。

### 哪些算到达

与[新邮件](background.md#新邮件)同一套条件，只去掉"未读"：

- 同一 UIDVALIDITY 下、UID 不小于同步前游标里 UIDNEXT 的、这次新插入的行；
- 在 INBOX 里（Gmail：在"所有邮件"里、带 INBOX 标签）；
- 不是移进来的：账户里别的文件夹存着 Message-ID 相同、投递时间（INTERNALDATE）也相同的一封时不算（`Messages::arrived`，
  索引 `messages_message_id`）。已发送和草稿不算"别的文件夹"：发给自己（或 Bcc 自己、发到自己在的列表）的信，已发送里那份
  与收件箱里那份 Message-ID 相同，APPEND 不带日期，已发送那份的投递时间是保存的时刻，多半与投递同一秒。

由此：

- **首次同步、UIDVALIDITY 改变、重建数据库、Gmail 模式切换都不跑规则**：绝不会因为重新同步而把几千封旧邮件突然搬走。
  已有的邮件只由用户明确要求时处理（[已有的邮件](#已有的邮件)）。
- **关着 catmail 时到的信**仍在游标之上，下次同步照样处理；用户已在别的设备上把它移出收件箱的，不在 INBOX，不处理。
- **已读的也处理**：规则是用户事先说好的意图，在手机上先读过一封不改变它该去哪里。
- **移回收件箱的不再处理**：在别的客户端把信从废纸篓、垃圾邮件或别的文件夹移回收件箱，它在收件箱拿到新 UID，像是新到的；
  再跑一次规则或屏蔽，就会把用户刚救回来的信又移走。Gmail 上靠 `X-GM-MSGID` 认出移动，普通 IMAP 上没有这样的标识，于是看
  投递时间：MOVE、COPY 保留原来的 INTERNALDATE（RFC 3501、6851），移回来的与来源那封 Message-ID、投递时间都相同；同一封信
  再投递一次（邮件列表一份、直接抄送一份）有自己的投递时间，照常处理。只比服务器给的时间是否相等，不碰本地时钟。
  没考虑用"投递时间早于上次同步"判断：要拿本地时钟比服务器的时间，偏差超过余量就漏处理新信，而余量之内（被规则移走后几分钟
  就救回来，最常见的情形）又认不出来。认不出的情况都只是规则再跑一次（原来的行为）：来源那行在收件箱同步之前已经删掉（先
  同步了来源文件夹；服务器没有 UIDPLUS 时 catmail 自己的移动），或客户端用 APPEND 搬信、没保留投递时间。同一封信的两份投递
  落在同一秒时，第二份不处理，留在收件箱。
- Gmail 自己的过滤器已经在服务器上跑过，跳过收件箱的信不算到达，catmail 的规则不碰它。
- 只看收件箱，不看已发送、垃圾邮件（"永不进垃圾邮件"要看垃圾邮件的到达，见[分期](#分期)）。

### 回放与失败

规则写的是普通的 `pending_ops`，所以离线可用、被拒绝时撤销（邮件回到收件箱，op 标为 `failed`，用户在待同步的改动里看得到）。

- 后台同步：写完 op 后 `Engine::wake`，INBOX 步骤结束就回放，与用户操作相同。
- `sync_account`（CLI 的 `catmail sync`）：回放在同步开头，规则在其后才入队；同步末尾有规则入队的话再回放一次，一次性的命令
  不留尾巴。这次回放的结果并进同步报告（各文件夹的 `ops_applied`、`ops_failed`）：服务器拒绝了规则的移动，`catmail sync`
  照样以失败退出。
- `sync_one`（打开文件夹时的 `sync_folder`、应用规则前的同步）也一样：有规则入队就在同一个连接上再回放一次，结果加进它的
  报告。应用规则前的同步可能让到达规则先整理掉新邮件，之后的显式匹配什么也不剩、不要求回放；一次性的 CLI 也只回放应用
  报告里的账户，没有这一步那封就只在本地移走了。要不要回放看同步的每个位置：Gmail 上同步 Trash 也会同步"所有邮件"，
  到达规则在那里入队，而 Trash 的报告只是它自己的。
- 规则的目标文件夹已不存在（服务器上被删）：规则标为**失效**（见[存储](#存储)），界面提示，**整条不执行**，直到用户给它另选
  文件夹；其余规则照常。账户没了它要的 Archive / Junk / Trash 时同样整条不执行（`Rule::doable`）。只做其余动作更糟：
  "移到 Shopping + 标已读"丢了文件夹后，信留在收件箱却标成了已读，因为已读也不通知，用户就看不到它了。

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
| 包含字词 | 主题、发件人、收件人、正文 | 到达时先取正文，见下 |
| 不包含字词 | 同上 | 有任一词就不匹配 |
| 有附件 | `has_attachments` | 到达时由 BODYSTRUCTURE 粗略判断 |
| 大小 | `RFC822.SIZE` 大于 / 小于 | |

填了的字段都要满足；一个字段里的几个词也都要满足（发件人、收件人的逗号除外）。至少要有一个条件。"有没有条件"按搜索的
解析来算（`SearchTerm::parse`），与匹配同一套：只写了字段名（`subject:`）或只有标点（`$$$`，索引里没有它）的文字解析出来
没有词，匹配会把这个条件整个丢掉、反而匹配更多（"发件人是 shop、包含 $$$、删除"会删掉 shop 的所有来信），所以
`RuleCriteria::check` 拒绝（`RuleProblem::NoWords`），`Messages::matching` 遇到这样的条件也什么都不取。只有空白才算没填。

- **与搜索同一套匹配。** 条件编译成 `SearchTerm`，在同一个事务里对到达的几封跑 `messages_fts` 的查询
  （`Messages::matching(Candidates, &criteria, &WordsFound)`），复用 `Messages::search` 构造 FTS 字符串的代码（CJK 双字
  切分、整词、忽略大小写），不另写一套匹配。规则的预览就是这次查询换成账户的收件箱（`Candidates::Inbox`）；GUI、CLI 和 MCP
  的预览是同一个函数。
- **到达时先取正文。** 同步拉来的只有邮件头，正文要等预取（不一定开着、受每日预算限制）。账户有含字词的规则时，写闭包
  之前先在同步的连接上取下到达邮件的正文（`prefetch::ahead`，与预取同样只取文字、大邮件不取附件），和邮件头存进同一个
  事务，规则只对本地的 FTS 匹配（`Rules::run`）。只取规则可能用得上的（`sync::rules::wanted`）：在一个会回滚的写事务
  里（`Db::rolled_back`）先存下这一批的邮件头，挑出到达的、发件人没被屏蔽的，再对每条含字词的规则用去掉字词的条件匹配
  （`Rules::reading_bodies`，与执行同一个 `matching`，不另写一套头部匹配），取它们的并集；"发件人是银行 + 包含对账单"
  只取银行来的。"有附件"不参与收窄：存下正文会更新它。超过上限（`whole_message_limit`）的正文部分与打开时一样不取、算作附件，规则和搜索
  都不读它。
  - **为什么不问服务器。** 原先到达时对每条规则发 `UID SEARCH UID <到达的> <词>`，由服务器判断有没有这些词。各家的搜法
    不一样：Gmail 的 `X-GM-RAW` 按整词匹配（词中间的片段、前缀搜不到），QQ 邮箱无视 `TEXT`，Coremail 不能按文字搜，
    Exchange（Outlook.com）只接受 US-ASCII（[MS-STANXIMAP] SEARCH 一节：`BADCHARSET (US-ASCII)`，中文搜不了；不带
    CHARSET 发中文则答空，#463）。同一条规则，到达时与预览、搜索的结果就不一致，"服务器答没有"也不一定是真没有（#462 担心
    索引晚于投递；实测 Gmail、Outlook.com 没有延迟，但别的服务器无从逐一验证）。本地匹配对每个账户、对预览都是同一套
    （CJK 双字切分、整词、忽略大小写）。
  - **代价：新邮件通知等正文。** 规则在存下新邮件的事务里执行，所以通知要等这次下载：每批记一条日志（"fetched arriving
    mail's bodies for the rules"，封数、字节、耗时）。开着预取时这些正文随后本来也要取（[新邮件随同步取下](bodies.md#后台预取)），
    流量不变，只是提前；问服务器时每条规则一问一答（"不包含"每个词一次），规则多时取正文反而更快。没开预取的引擎
    （一次性的 `catmail sync`）只为规则取，用默认的预算和大小上限：服务器的下载限额不看客户端开没开预取。
  - **取不到时从严。** 预算用完、服务器暂停（超限）、拒绝这一封：这封只有邮件头可看。"包含"只看
    邮件头，少匹配几封无害；"不包含"在正文没下载的邮件里无从确认，这些邮件**不匹配**（`Messages::matching` 要求
    `body_state = 'full'`）。"不包含"多半是用来保护某些邮件的，看不到正文就动手，可能把它要放过的邮件移走。服务器说账户
    超限、或连接断了：停止再取，已有的照样存下、规则照样执行，然后这次同步失败，下次重来（与预取的超限暂停同一套记录）。
  - 放弃的做法：等后台下载了正文再跑一次规则。规则拆成两个事务，邮件先在收件箱出现再被移走，崩溃后可能不再跑。
  - **预览与应用到已有邮件时问服务器**（`search::for_rule`，限定在收件箱）：收件箱里已有的邮件大多没有下载正文，逐封下载并不现实，而此时用户也在看着列表确认结果，因此改为向服务器询问正文搜索结果（支持通过 CLI 的 `--local` 离线预览，只查本地）。具体做法如下：
    - 服务器命中的结果转为本地邮件 ID 集合（`WordsFound`）："包含字词"按"本地命中或服务器命中"判定，"不包含字词"按"本地和服务器都没命中"判定；遇到不支持按文字搜的服务器、仅支持 ASCII 搜索且词含非 ASCII 字符的服务器（如 Exchange，见[问服务器](storage.md#问服务器)），或搜索出错时，仅使用本地结果，"不包含"同样从严处理（未下载正文的邮件不匹配）。
    - "服务器已答复"的判断精确到每封邮件（`WordsFound::asked`）：服务器只能搜到搜索前已在该文件夹且有 UID 的邮件（`Messages::searched_in`），正文未下载的邮件只有在这一集合中才视为已被服务器覆盖。本地刚移入收件箱、服务器上仍在归档里的邮件没有 UID，不会被收件箱搜索覆盖；反过来，服务器上已移出收件箱但本地尚未同步的邮件仍有 UID，没搜到也会被当作未命中。因此应用前必须先同步收件箱（见下文），而预览不同步，数字可能差一两封。
    - `search::for_rule` 与搜索框的 `search::on_servers` 共用连接和逐文件夹搜索逻辑，但不做数量截断（搜索框每个文件夹只留最新 1000 封），且要求每个位置都返回成功才算数：规则漏判会误操作已有邮件，而搜索框漏掉只是少显示几条。
- 发件人可以伪造。规则只管整理，不做安全判断；"永不进垃圾邮件"之类会放行邮件的动作要另想（第二期）。

## 动作

| 动作 | 普通账户 | Gmail |
|---|---|---|
| 跳过收件箱（归档） | 移到 Archive（`MovePlan`；没有 Archive 的账户不提供，`MovePlan::can_archive`） | 去掉 `\Inbox` |
| 标为已读 | `+\Seen` | 同左 |
| 加星标 | `+\Flagged` | 同左 |
| 移到文件夹 / 加标签 | 移到一个文件夹 | 加一个标签；与"跳过收件箱"一起就是移动 |
| 移到垃圾邮件 | 移到 Junk | 移到 `\Junk` 位置（Gmail 当作"报告垃圾邮件"） |
| 删除 | 移到 Trash（`DeleteMode::OnlyToTrash`，从不永久删除） | 移到 `\Trash` 位置 |

**合并。** 按顺序对每封到达的邮件匹配所有生效中且已启用的规则，命中的规则全部执行：

- 标记（已读、星标）和 Gmail 的标签取并集；
- **去向**（归档、普通账户的移到文件夹、垃圾邮件、删除）一封邮件只能有一个，按规则顺序第一个生效，之后的忽略。Gmail 上
  归档（去掉 `\Inbox`）也算去向：规则 1 归档、规则 2 删除，两种账户上都是归档，同一组规则导入导出到别的账户结果相同。
  Gmail 的标签不是去向，取并集。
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
  From 里屏蔽不了的地址（没有域名，如 `root@localhost`）、用户自己的地址跳过；一个都屏蔽不了（包括没有 From）时报错，信不动。
- **不能屏蔽自己**：任何账户或发件身份的地址，以及它们所在的域（`@gmail.com`），都拒绝（`Rules::block`）。否则在已发送里，
  或对发给自己的信点屏蔽，会把自己的地址放进全局列表：以后发给自己的信都进垃圾邮件，这一封也被移走。
- **读信区**：发件人被屏蔽的邮件（不论在哪个账户、哪个文件夹）头部显示"已屏蔽此发件人"和"取消屏蔽"；取消屏蔽不移回邮件。
- 屏蔽只由用户做（GUI、CLI）：agent 不能屏蔽，也不能起草屏蔽，见下文。
- 与 Gmail 网页版自己的屏蔽列表互不相通（IMAP 看不到它）。
- 与"标为垃圾邮件"的区别：后者只移这一封；屏蔽管的是以后的。
- **Gmail 上屏蔽比 Gmail 自己的屏蔽更重**：用 IMAP 把信移进 `[Gmail]/Spam`，Gmail 当作"报告垃圾邮件"，用来训练它的过滤器；
  Gmail 网页版的屏蔽只是一条过滤器，不报告。屏蔽时移走的那一封、以后被屏蔽的发件人的来信，以及规则的"移到垃圾邮件"，都
  这样算。用户屏蔽一个发件人本来就是不想要它的信，报告与本意相符，接受。

## 已有的邮件

规则生效时（用户自己新建保存，或 Apply 一份草稿），对话框显示收件箱里有几封匹配，可勾选"同时应用到这 N 封"，默认不勾：

- **只取收件箱。** 去向类的动作作用于已发送、归档等文件夹会把那里的邮件搬走，不是用户写规则时想的。
- 一次批量，走同一条操作队列（回放按目标分组合并，一批几千封也只是几条命令），之后对这个账户回放。
- **先同步收件箱**（`sync::sync_one`，开头先回放已有队列）：匹配必须针对服务器上此刻的收件箱，而不是本地旧视图。否则，如果一封邮件已在手机上归档而本地还在收件箱：在 Gmail 上它在"所有邮件"中的 UID 依然有效，规则会误把用户想保留的邮件移进废纸篓；在普通账户上它的 UID 已不在收件箱，搜索"不包含"时查不到它却会误以为已搜过。与其在本地状态上逐一打补丁（比如按文件夹再查一次 `UID SEARCH UID`、Gmail 再核对 `X-GM-LABELS`），不如直接做一次增量同步（应用规则是低频手动操作，可以接受），把时间窗口缩到"同步完成到写入动作"的那几秒，与手动操作一致。
  - **同步失败即中止**：离线或服务器拒绝打开收件箱（如打不开"所有邮件"）时，不能用旧视图强行匹配。尽管单文件夹拒绝不会让 `sync_one` 整体返回 `Err`（只记在报告的 `error` 中），应用流程仍会据此失败（`Error::FolderNotSynced`，错误类别沿用报告中的错误）。
  - **预同步回放计数（`RuleApplied::replayed_first`）**：预同步阶段执行的操作回放（含同步前已在队列里的操作、到达规则新入队的操作，以及断线重连后的重试）覆盖整个账户的队列而不只是收件箱，其被拒操作不导致应用本身失败。这些结果汇总为账户级的 `sync::sync_one_replayed`（类型为 `ReplayCounts`，只包含可累加的计数：已执行数、已撤销的被拒数、已存入草稿数），直接交出整份计数而不使用 `ReplayReport`（后者的 `pending`、`drafts_failed`、`error` 在此处无意义，且易让人误以为是完整的队列报告）。CLI 会直接回放该账户并把两段计数相加（`ReplayReport::add`、`Replays::add`），保持与命令收尾回放口径一致。
  - **`activate_rule` 的两阶段返回**：需要同时应用到收件箱时，先同步再激活规则（同步失败则草稿保持不变）。规则激活之后再执行匹配和应用；如果在这几秒窗口内规则被改或目标文件夹被删，应用会失败，但规则本身已经激活（不为这几秒把激活与应用锁在同一个事务里）。因此 `activate_rule` 只在激活失败（草稿仍在或已被删）时整体返回 `Err`；激活成功后的应用结果通过独立的 `Option<Result<RuleApplied>>` 返回，调用方无需再查询一次规则去猜测哪一步失败。预览不做同步（只读操作，结果可能差一两封）。
- 规则有动作无法执行（文件夹已丢失，或账户没有对应的 Archive / Junk / Trash）时拒绝应用（`RuleProblem::ActionGone`，`Rule::doable`），而不是误报匹配 0 封或只执行剩余动作：core 在同步与问服务器之前检查一次，`Rules::apply` 在写事务内再查一次。
- 匹配在前（需要问服务器，可能耗时），实际写入在随后的写事务里：写事务里会核对规则是否仍与匹配时一致（`Rules::apply` 比对 `RuleSpec`，若期间被修改则返回 `Conflict`，防止拿新动作处理旧条件选出的邮件），且仅处理此刻仍在收件箱中的邮件（期间已被用户归档或移走的留在原处）。`MailClient::apply_rule` 返回的 `RuleApplied` 包含收件箱里的命中封数（原本就已满足规则动作要求的邮件，例如原本就是已读，虽然不会再排队生成操作，但仍计入命中数），以及实际排入队列的改动数（例如一封邮件同时标已读和归档会记为两条操作）。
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
- 草稿记下是哪个令牌起草的（`proposed_by`，令牌的名字：令牌没有别的标识，限流、日志也用它；删掉令牌再建一个同名的，
  新令牌接手旧令牌的草稿，名字是用户起的，多半是同一个 agent，草稿也照样要用户审核）和 `revision`（每次修改加一；内容没变的修改，比如 agent 没收到
  答复而重试，不加，用户正在看的版本仍然有效）。目标文件夹被删时触发器也给它加一：用户看到的"移到 Shopping"已经不是
  它现在会做的事，按旧的 revision Apply 是 `Conflict`。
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
- **上限**：每个令牌在每个账户最多 20 份等待审核的草稿，多了拒绝（引擎的 `TooManyRuleDrafts`，类别 `OverLimit`，MCP 答
  `over_limit`），不让失控的 agent 把审核列表塞满。按令牌而不是按账户算：agent 只能撤回自己的草稿，共用一份上限时一个
  agent 占满，别的只能等用户处理。令牌是用户自己建的，总数随之有限。
- 答复里明确说明草稿必须由用户在 catmail（GUI 的审核对话框或 `catmail rules apply <id>`）中审核并 Apply 才会生效，让 agent 能如实转告用户，不会误以为规则已生效。
- 改动照常记日志（令牌、工具、规则 id、结果）；条件里的文字（字词，也包括发件人、收件人：它们是用户的邮件里有谁，不是一封草稿发给谁）不进日志，`tools::logged` 会把 `criteria` 下的文字统一替换成字数。

### 在 catmail 里 Apply

- **提示**：有新草稿时（`Event::RulesChanged`）主窗口弹一个 toast："〈令牌名〉 proposed a rule · Review"；Settings › Rules 的
  顶部列出等待审核的草稿，侧栏的设置入口带一个计数。
- **审核以条件和动作为准，不以名字为准**：名字是 agent 写的，"归档 newsletter" 这样的名字可以掩护一条删除银行邮件的规则。
  审核的地方显示条件和动作本身（或由它们生成的摘要），名字只作次要信息，不能代替它们；toast 和草稿列表也不显示名字。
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
    replaces      INTEGER,
    -- Bumped by each change of a draft: activating it names the revision the user saw.
    revision      INTEGER NOT NULL DEFAULT 0,
    hits          INTEGER NOT NULL DEFAULT 0,
    last_hit_at   INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK (state IN ('active', 'draft')),
    CHECK ((state = 'draft') = (position IS NULL)),
    CHECK (state = 'draft' OR (proposed_by IS NULL AND replaces IS NULL)),
    UNIQUE (id, account_id),
    FOREIGN KEY (replaces, account_id) REFERENCES rules(id, account_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX rules_account ON rules (account_id, state, position);
CREATE INDEX rules_folder ON rules (folder_id) WHERE folder_id IS NOT NULL;
CREATE INDEX rules_replaces ON rules (replaces) WHERE replaces IS NOT NULL;

-- Before the folder goes, while the rules still name it: whichever path deletes it
-- (sync finding it gone, the user deleting it, the account's mode changing).
CREATE TRIGGER rules_folder_deleted BEFORE DELETE ON folders BEGIN
    UPDATE rules SET folder_id = NULL, folder_lost = 1, revision = revision + 1
    WHERE folder_id = old.id;
END;

-- Senders whose mail arriving in any account goes to its Junk folder.
CREATE TABLE blocked_senders (
    address    TEXT PRIMARY KEY, -- lowercase; 'a@b.c', or '@b.c' for the whole domain
    blocked_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT, WITHOUT ROWID;
```

- `folder_lost` 由触发器 `rules_folder_deleted` 在文件夹的行删除前置位：删文件夹的路径不止一条（同步发现服务器上没了、用户
  删除、账户的模式切换），触发器不会漏掉哪一条。重命名的文件夹 id 不变，规则照常；服务器上删了又建的同名文件夹是新的 id，
  规则仍是失效，要用户重新选（不按名字自动接上，名字可能已是另一个文件夹）。失效的规则整条不执行、不能应用（见上文）。
- `replaces` 只指向同一账户的生效中规则：同一账户由复合外键 `(replaces, account_id)` 保证（删一个账户不会连带别的账户的
  草稿），生效中由 repository 检查。
- 条件存成 JSON（`RuleCriteria`，`catmail-types`）而不是拆成列：字段以后会加（正文、List-Id），也不在 SQL 里按条件查规则。
- 命中次数和时刻在规则执行的同一个事务里更新，设置里每条规则旁边显示"上次命中"，规则写错时用户有迹可循。
- 规则行变化时发 `Event::RulesChanged { account }`，不管是谁改的：用户或 agent 改规则；删掉规则要移去的文件夹（本地删或同步发现
  服务器上没了，触发器把它改成 `folder_lost`）；删掉账户（在 `AccountRemoved` 之后）；规则命中（同步每存一批邮件至多一次）。
  这些随 `Touched::rules` 走，和邮件的事件一起由 `events::announce` 发出。屏蔽列表变化时发 `Event::BlockedChanged`（不属于
  某个账户）。前端只跟这两个事件：`catmail-frontend` 的 `Refresh::after` 把它们译成重读 rules、blocked，和侧栏、列表一起节流。

## 门面 API

```rust
MailClient::rules(Option<AccountId>) -> Vec<Rule>             // 生效中的（按顺序）和草稿
MailClient::rule(RuleId) -> Rule                              // 一条，生效中的或草稿；没有则 RuleNotFound
MailClient::create_rule(account, RuleSpec) -> Rule            // 用户新建，直接生效；RuleSpec::check 校验动作对这个账户可用
MailClient::update_rule(RuleId, RuleSpec) -> Rule
MailClient::set_rule_enabled(RuleId, bool) -> Rule
MailClient::delete_rule(RuleId)
MailClient::move_rule(RuleId, position) -> usize            // 放到账户生效规则的第 position 位（从 0 起，超出则放最后），返回实际位置；草稿没有位置
MailClient::preview_rule(account, RuleCriteria, limit, ask_servers) -> RulePreview  // 收件箱里匹配的最新几封，和总数；条件不成立（RuleCriteria::check）时 InvalidInput
MailClient::apply_rule(RuleId) -> RuleApplied                // 先同步收件箱，再应用到其中已有的：匹配了几封，和排进队列的改动

// agent 的草稿（MCP 调用，带令牌名）
MailClient::draft_rule(account, RuleSpec, proposed_by, replaces: Option<RuleId>) -> Rule
MailClient::update_rule_draft(RuleId, proposed_by: String, RuleSpec) -> Rule
MailClient::discard_rule_draft(RuleId, proposed_by: String)   // 用户丢掉草稿用 delete_rule
MailClient::activate_rule(RuleId, revision, edited: Option<RuleSpec>, apply_to_inbox) -> (Rule, Option<Result<RuleApplied>>)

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
  - 顶部是等待审核的草稿（有的话），每行：条件的摘要，下面一行是动作的摘要、起草的令牌和账户，右边 Review。
  - 按账户分组的生效中规则，顺序就是执行的顺序。账户标题后面淡色写着这个账户有几条规则，行尾是和侧栏一样的折叠按钮，点标题整行也折叠；折叠只记在
    窗口里（`Folded`），不进设置，默认都展开。每行：名称（没有名字时用条件的摘要），下面一行是动作的摘要和上次命中，
    右边是编辑按钮、开关和一个菜单（Move up、Move down、Delete）。行本身不可点：打开编辑只有那个按钮。失效的规则换成警告图标，第二行说明原因。
    排序用菜单而不是拖动：nsh 没有可排序的列表。
  - "New rule"。
  - 最后是"已屏蔽的发件人"（所有账户共用），每行一个取消屏蔽的按钮；下面的输入框手动添加地址或 `@域名`，写得不对时
    引擎的原因留在输入框下。
- **编辑 / 审核对话框**（新建、编辑、审核草稿是同一个表单）：

  ```text
  ┌ Review rule ──────────────────────────────────────┐
  │ ✦ Proposed by claude-desktop, changing "Newsletters"│  ← 只有审核草稿时
  │ Account       [ me@gmail.com           ▾]         │  ← 有多个账户时；已有的规则只显示
  │ From          [ news@shop.example               ] │
  │               Now: old@shop.example               │  ← 草稿改了这个字段时：旧规则现在的值
  │ To            [                                 ] │
  │ Subject       [                                 ] │
  │ Has the words [                                 ] │
  │ Doesn't have  [                                 ] │
  │ Larger than   [ 5 MB ]  Smaller than [       ]    │
  │               ☐ Has an attachment                 │
  │ Name          [ Optional                        ] │
  │ ───────────────────────────────────────────────── │
  │ ☑ Skip the Inbox  ☑ Mark as read  ☐ Flag          │
  │ ☐ Move to Junk    ☐ Move to Trash                 │
  │ Add label [ Shopping ▾]                           │
  │ ───────────────────────────────────────────────── │
  │ 23 messages in the Inbox match                    │
  │ Bob · Weekend plans                               │  ← 最新的三封
  │ ☐ Also apply to mail already in the Inbox         │
  │ [Discard]                  [Cancel] [Apply / Save] │
  └───────────────────────────────────────────────────┘
  ```

  - "Add label" 在普通账户上是 "Move to"，选项是"None"和规则能用的文件夹。大小是带单位的文本（`5 MB`、`500 KB`，
    只写数字按 MB，与 CLI 的 `--larger` / `--smaller` 共用 `parse_size`），已有规则的大小原样读回，不丢精度。
  - **实时预览**：修改条件后待输入停顿即更新预览（`preview_rule` 同样问服务器），直接显示收件箱中匹配的总数和最新三封，不替换主窗口背后的列表。如果条件再次变化，旧预览会被丢弃：服务器端搜索会在当前命令结束后停止，"不包含"的剩余字词不再查询，把连接让给下一次预览（与列表搜索共用同一个 `Abandoned` 取消机制）。仅当有匹配结果时才显示 "Also apply" 选项；一旦修改条件或切换账户，勾选立即取消并在新预览返回前隐藏，防止用户误把针对旧结果的勾选带到新条件上。
  - **动作约束与校验**：哪些动作可用（缺失对应文件夹时置灰，但已选中的项允许取消以免死锁）以及互斥规则（归档、移到文件夹、垃圾邮件、删除四者只能选其一，选其一自动取消其余；Gmail 上归档和加标签可并存）都由 `catmail_frontend` 的规则模型直接调用引擎函数计算（`RuleActions::send_to` 与 `RuleSpec::check` 共用 `Destination::goes_with` 表，是否 Gmail 同样看文件夹 `is_gmail`）。无法保存时原因直接显示在对话框内。
  - **审核草稿与修订号冲突**：审核时标题下会显示起草的令牌和被修改的原规则；与原规则不同的字段和动作用强调色突出，文本和大小字段下方附带旧值，移入垃圾邮件或废纸篓的动作选中时标警告色。用户先改再 Apply 则以改后的为准。如果审核期间草稿被 agent 修改（修订号变化），Apply 不会生效，而是先比对窗口打开时的修订号再校验表单（否则当草稿目标文件夹在此期间被删时，存储层已清空文件夹并提升修订号，旧表单会先卡在本地校验而无法触发引擎的冲突提示），随后将对话框刷新为最新内容并提示用户重新确认；草稿已被撤回时则关闭对话框并说明。Discard 直接删除草稿，无需二次确认。
  - 表单在放不下的矮窗口里滚动，标题和按钮留在原处。
  - 保存后勾了"Also apply"的，应用到收件箱的结果用 toast 说；规则已存好而应用失败时也在 toast 里说，对话框照常关。
- **入口**：
  - 读信区工具栏的两个按钮："Filter messages like this"（新规则，预填发件人地址和邮件的账户）与"Block sender"
    （确认后屏蔽，邮件移到垃圾邮件，列表走到下一封）。列表的行没有右键菜单，所以放在工具栏。
  - 搜索时，列表的筛选菜单多一项"Create rule from search"：搜索框里的 `from:`、`to:`、`subject:` 变成对应的条件，
    其余的词进"Has the words"。搜索里的几个 `from:` 是"都要有"，所以合成一个备选项（空格隔开），不是逗号隔开的"任一"；一个词里的逗号（`from:"Smith, John"`）也换成空格，不然会被拆成两个备选项。
  - 有新草稿时一条 toast（"〈令牌〉 proposed a rule"，带 Review 按钮）；侧栏底部设置按钮旁边显示待审核草稿的数量，
    点它打开 Settings › Rules。窗口打开时已有的草稿不弹 toast，只计数。toast 也显示在规则编辑器上面：编辑器开着
    别的规则时按 Review，不顶掉正在编辑的，等它关上再打开审核。
- **读信区**：发件人被屏蔽的邮件在头部下面显示一行"You blocked this sender"和 Unblock；取消屏蔽不移动邮件。屏蔽的是
  整个域时写的是"You blocked everyone at 〈域名〉"：Unblock 去掉的是那一条，放回来的是整个域。命中屏蔽列表里好几条时
  （几位发件人、几个域）逐条写出来：Unblock 去掉的就是写出来的这些。

模型（表单、校验、摘要的措辞、互斥规则、草稿与旧规则的对照、哪些草稿还没提示过）在 `catmail-frontend` 的
`mailbox::rules`，视图在 `catmail-gui`：窗口读到的规则和屏蔽列表（跟着 `RulesChanged`、`BlockedChanged` 重读）与对话框在
`windows/rules/`，设置页在 `windows/settings/rules.rs`，从邮件和搜索出发的命令在 `mailbox/rules.rs`。

### CLI

```text
catmail rules [list] [--account A]          列出生效中的和草稿
catmail rules add --account A --from … --archive --read [--folder F] [--apply-to-inbox]
catmail rules edit ID … / rm ID / mv ID --to N / enable ID / disable ID   # mv 的 N 从 1 起，超出放最后
catmail rules run ID                         应用到收件箱里已有的
catmail rules preview --account A --from … [--local]   收件箱里匹配的
catmail rules drafts                         等待审核的草稿
catmail rules apply ID [--apply-to-inbox] [--yes] / discard ID
catmail block ADDRESS / unblock ADDRESS / blocked
```

`--json` 照 [CLI](cli.md) 的约定。

## 分期

1. **第一期**：规则（上表的条件和动作，到达时先取正文）、全局屏蔽、应用到收件箱里已有的、CLI；MCP 的 `list_rules`、
   `preview_rule`、起草三件套；Settings › Rules、审核对话框、读信区和搜索的入口、读信区提示（都已实现）。
2. **第二期**：
   - "永不进垃圾邮件"：同时看垃圾邮件文件夹的到达，命中的移回收件箱；要想清楚伪造发件人的问题（至少要求 DKIM 对齐的
     `Authentication-Results`，这要多拉一个邮件头）。agent 起草的草稿里，这类放行邮件的动作要更醒目。
   - 条件加 List-Id（多拉 `LIST-ID` 头），配合退订。
   - 导入 / 导出（JSON，及 Gmail 的 `mailFilters.xml`）；导入的规则先成为草稿，逐条审核。

## 测试

假 IMAP 服务器（`catmail-testkit`）上：

- 匹配的新邮件到达：本地立即归档 / 移动 / 加标签 / 标已读，回放到服务器；`NewMail` 不含被移走、标已读的；后台预取不认领它们。
- 首次同步、UIDVALIDITY 改变、Gmail 模式切换时不跑规则；中断后重来不重复执行（已存下的行不再插入）。
- 别的客户端把信从别的文件夹、垃圾邮件移回收件箱（投递时间不变）：规则和屏蔽都不再处理；同一封信再投递一次照常处理。
- 屏蔽没有域名的发件人：报错，信不动。
- 多条规则：标记取并集，去向按顺序第一条；屏蔽先于规则，命中后规则不再执行。
- 屏蔽对每个账户都生效；没有 Junk 的账户上邮件留在收件箱、不通知。
- 草稿不执行；`replaces` 的草稿 Apply 后替换旧规则、位置不变；旧规则被删时草稿随之删除。
- `activate_rule` 的 revision 对不上时 `Conflict`；草稿数量上限。
- 服务器拒绝规则的移动：邮件回到收件箱，op 为 `failed`。
- 目标文件夹被删除：规则标为失效、整条不执行（标已读也不做）、不能应用；重命名不影响。
- 同步取正文期间用户停用了规则：按停用后的执行。
- 发给自己的信（已发送里有同一封、投递时间相同）：照常算到达，规则执行。
- 屏蔽自己的地址或所在的域：拒绝；对自己发的信点屏蔽：报错，信不动。
- 只取规则可能读的正文：发件人被屏蔽的、其余条件不满足的不取。
- 条件只有标点（`$$$`）：拒绝（`NoWords`），不当作没填。
- 一个令牌的草稿到了上限：别的令牌照样能起草。
- Gmail（假服务器的 `X-GM-EXT-1`）：归档是 `-X-GM-LABELS \Inbox`，加标签是 `+X-GM-LABELS`，垃圾邮件是 MOVE 到 `\Junk`。
- 字词只在正文里：到达时先取正文，规则照样生效，中文的词也是，服务器不能按文字搜也一样（不发 SEARCH）；预览问服务器找到，
  `--local` 的预览找不到。
- 到达时取不到正文（服务器拒绝这一封、超限）："不包含"的规则不动它，"包含"只看邮件头；超限时邮件照样存下，同步失败，预取暂停。
- "不包含"的词服务器没答复（`--local` 的预览）：正文没下载的邮件不匹配。
- `apply_rule` 只动收件箱里的；`preview_rule` 与执行的匹配是同一个函数。
- Gmail 上邮件在别处归档了、本地还没同步：`apply_rule` 先同步，不把它移进废纸篓。
- 规则的动作全都失效（目标文件夹被删）：`apply_rule` 拒绝，不报匹配 0 封。
- CJK 条件（`季度报告`）与搜索的匹配一致。

MCP（`catmail-mcp` 的 `src/tests/`）：层级（整理以下的令牌看不到起草工具）；别的令牌的草稿、生效中的规则对 `update_rule_draft`、
`discard_rule_draft` 是 `not_found`；范围外的账户、文件夹；工具列表与 schema 的快照。

GUI 的规则页、审核对话框（草稿被改后 Apply 得到重新读出）、读信区的入口和屏蔽提示在 `catmail-gui` 的 `src/tests/rules.rs` 里测（见[测试](testing.md#gui)）。
