# 存储

[← 架构](../architecture.md)

## SQLite

- `rusqlite`（bundled：三平台行为一致、自带 FTS5），WAL，`foreign_keys=ON`。
- 1 写 + 读池：`Store::write` 走唯一的写连接（Mutex），`Store::read` 从 4 个只读连接的池里借一个，
  都借出时等别的读归还。WAL 下读不必排在同步每批 200 条的写事务后面；快照在闭包的第一条查询时取得
  （`DEFERRED`），闭包内所有查询看到同一份已提交的状态，至少包含调用之前的所有提交。
  只读连接以 `SQLITE_OPEN_READ_ONLY` 打开，`read` 闭包里误写会直接报错；在迁移之后随 `Store::open`
  一起打开，不会看到旧 schema。没有内存数据库：另开的连接会是另一个空库，读池无从谈起，测试也用临时
  目录里的文件。闭包不得回调同一个 `Store` 的规则不变：写里套写会死锁，写里套读看不到未提交的改动，
  读里套读可能把池耗尽。
- `secure_delete=ON`：删除账户、UIDVALIDITY 重建、GC 之后，正文不会留在空闲页里等着被覆盖。代价是
  被释放的页都要（经 WAL）写一遍零，包括 FTS 合并释放的。没有用 `FAST`：它不清零进入空闲列表的溢出页，而大段正文正在溢出页里。
  - 它管的是被释放的页，管不到搜索索引里还在用的页：`contentless_delete` 删除一封邮件只记一个墓碑，
    它的词（连同位置）留在所在的索引段里，搜不到，但字节还在文件中，等这个段被合并时才消失。删掉的
    多了（删除账户、UIDVALIDITY 重建）FTS5 会很快合并这些段；零星删掉的一封要等后面的写入带来合并，
    没有期限（实测：删一封后词仍在文件里，再存入一万封后消失）。目前接受：要立刻清掉只能
    `'optimize'` 重写整个索引。正文、主题这些存在表里的原文不受影响，随删除清零。
- `journal_size_limit` 64 MiB：SQLite 的 checkpoint 只把 WAL 内容写回主库文件，但默认不截短 WAL 文件；如果不设上限，WAL 会一直保持进程期间最大那次事务撑开的大小直到退出（例如删除账户时清零空闲页会全量经过 WAL，实测 660 MB 的库删一个账户会使 WAL 涨到 619 MB；`release_free_pages` 搬页也经过 WAL，而 GUI 常驻会连续运行很多天）。设置 64 MiB 上限后，每次 checkpoint 之后的下一次提交会把 WAL 截回 64 MiB 以内（实测 124 MB → 67 MB；未设上限时始终保持 124 MB）。
- `auto_vacuum=INCREMENTAL`：SQLite 默认把删除腾出的页留在文件里等以后的写入用，文件只增不减，删掉一个
  账户，它占的空间永远不还给磁盘。这个模式多记一份每页归谁的指针表，平时不搬动任何页；
  `Store::release_free_pages` 把空闲页交还文件系统（每次 16 MiB、各自一个事务，中间让别的写入先走），
  随 [GC](#blobstore) 一起运行。
  - 必须在新库写入任何内容之前设置（`Store::open` 里先于 WAL），已有内容的库要整库 `VACUUM` 才能换上：
    这是发布前定下来的，不要挪到迁移里或建表之后。没有设置它的旧库上 `release_free_pages` 什么也不做。
- 迁移在 `crates/catmail-store/migrations/`，清单和执行在 `src/schema/`（`schema::to_latest`，`migrate.rs`）：
  `user_version` 记库已经跑过几个迁移，没跑过的按顺序在一个事务里跑完，提交前 `foreign_key_check`，
  失败就整个回滚；库的版本比程序认识的新（较新的 catmail 迁移过）就拒绝打开。
  发布之后迁移文件不可修改，改 schema 一律新增文件，迁移不能重排、删除。
  - 计数与 `rusqlite_migration` 相同，两者可以互换：这是约束，不要改成别的记法。
  - 迁移在事务里，`PRAGMA foreign_keys` 在其中无效。重建表的迁移关不掉外键，弄坏的引用由提交前的
    检查拦下。
- **备份用的快照接口**：
  - `Store::snapshot_settings`：在独立的只读连接上，把非缓存表（`schema/backup.rs` 的 `KEPT`）及 `sqlite_sequence` 逐行拷入最新 schema 的新库，并清空同步游标；测试会枚举全库所有表，确保新迁移加入的表明确归类到保留表或缓存表。
  - `Store::snapshot_full`：在独立的只读连接上通过 `VACUUM INTO` 原样拷贝整个库，并挂上 progress handler 以支持中途取消。
  - 恢复暂存库校验由 `Store::check`（检查 `integrity_check`、`foreign_key_check` 与 `auto_vacuum`）和 `Store::close`（不留 WAL）完成。备份容器格式与恢复流程见[备份与恢复](backup.md)。
- 约定：时间为 unix 秒；枚举列为 TEXT 不加 CHECK（新增变体无需重建表）；地址列表为 JSON；外部可见的 ID（accounts / folders / messages / drafts）用 `AUTOINCREMENT`，删除后不复用。
- **大文本列放在表的最后**（`message_bodies` 的正文，以及 `drafts` 的正文与引文，其中 HTML 排在纯文本之后）：当一行数据超过一个 SQLite 页时，后半截会被放进溢出页，而 SQLite 读取排在它后面的列时必须顺着溢出页链表逐页向后扫描。把小列排在前面，读取元数据或状态时就能完全避开正文溢出页；否则草稿列表、上传检查每次都要扫过每篇草稿的 HTML，GC 枚举正文引用的 blob 也要扫描整张正文表（实测在 4 万封、各 38 KB HTML 的库上，调整列序前扫描全表读取 1.8 GB，调整后降至 164 MB，配合 `message_bodies_raw` 部分索引后更只需读索引本身）。由于表列顺序发布后只能重建表才能改变，新建表须遵循此排列；后续 `ADD COLUMN` 新增的列只能追加在表尾，如果频繁读取的小列不幸落在大文本列之后，应为该小列建索引（如 `message_bodies_version`）。`messages` 表的行很少超过一页，无此顾虑。

## Repository 与级联

`Store::read` / `Store::write` 的闭包拿到一个 `Db`，它把各个 repository（`db.folders()`、
`db.drafts()`……）绑在同一个事务上，跨表的改动要么全部提交，要么全不提交。repository 之间的调用只有一个
方向：

- **调用方向顺着外键**：每个 repository 只能调用它自身外键所指向的下游 repository（例如草稿调用身份和文件夹，操作调用邮件和文件夹，邮件调用文件夹），绝不反向调用引用它的上游。唯一的例外是附件：附件从属于正文，`messages` 在保存正文时一并写入附件，而 `Attachments` 不认识 `messages`。SQL 查询本身仍可按需 `JOIN` 其他表，此规则只约束 repository 之间的代码依赖。
- **跨表级联放在上一层**：当一处改动需要连带修改引用它的其他表时，逻辑写在 `Db` 的方法（`cascade.rs`）中，由它依次协调各个 repository，各方只负责自己的部分。例如删除文件夹（`Db::remove_folder`）时连带清除按该文件夹 UID 记录的操作与草稿副本，删除身份（`Db::delete_identity`）时先把使用该身份的草稿转给默认身份，发件箱发送完成后随条目删除对应草稿（`Db::finish_outbox`）。排查一处改动会波及哪些表，直接看 `cascade.rs` 即可。
- **公共基础设施在最下层**：所有 repository 共用 `Touched`（记录改动波及的列表供事件通知使用）与 `columns`。

```text
Db 的级联方法（cascade）
  ↓
drafts → identities、folders
ops → messages、folders
messages → folders、attachments
accounts、outbox、prefetch
  ↓
touched、columns
```

目录：

- `messages/`：邮件行，和挂在邮件行上的东西。`Messages` 分几个文件：同步存进来、改动和删除的（`sync.rs`），
  列表、搜索、读一封邮件和新邮件（`lists.rs`），正文、预览、搜索索引和从服务器哪里取（`bodies.rs`），把邮件分到
  会话里和读一个会话（`threads.rs`，见[会话](#会话)）。同一目录里
  还有正文的附件（`attachments.rs`）、搜索索引的分词（`fts.rs`，只有邮件用）、正文预取记下的东西（`prefetch.rs`）。
- `ops/`：本地改动和回放的队列，见[操作队列](op-queue.md)。
- 其余的 repository（账户、身份、文件夹、草稿、发件箱）、级联（`cascade.rs`）、`touched.rs` 和 `columns.rs`
  在 `src/` 下，连同数据库本身（`lib.rs`、`error.rs`）、blob 和只给用户读写的文件（`blob.rs`、
  `private.rs`）。
- `schema/`：迁移的清单（`mod.rs`）、把库迁到最新（`migrate.rs`）、给备份用的两种快照（`backup.rs`）。放在一起：
  加表的迁移同时要说这张表在备份的哪一边，测试会拦着。

## 邮件行

一行是服务器上的一封邮件：它的位置（`kind = 'location'` 的文件夹）和那里的 UID，见
[架构](../architecture.md#一行是服务器上的一封邮件uid-绑定-uidvalidity)。Gmail 上一行是一个 `X-GM-MSGID`
（`gm_msgid`，账户内唯一），其余邮箱是标签（`message_labels`），见[位置与标签](labels.md#存储)。补充：

- 移动得到新的 UID：服务器给出 COPYUID 时同一行改为新的（文件夹, UID），否则旧行删除、同步时成为
  新的一行。本地移动过来、服务器还没移动的行 `uid` 为空。
- 普通账户上不同文件夹里的副本不关联：`EMAILID`（RFC 8474）相同的副本 flags 仍各自独立，只能用于分组。
- **先存下、还没有用到的列**：`internal_date`（INTERNALDATE 本身；`date` 仍是 Date 头，没有时才用它）。
  同步本来就取到了它，存下只多几个字节；不存的话，以后要用就得让每个用户把所有邮件的头重新拉一遍，加列
  本身反而便宜。列表现在按 Date 头排序，它由发件人填写，日期写在未来的邮件会一直排在最前，要改成按收信
  时间或拿它修正，靠的是 `internal_date`。现在没有查询读这一列，也没有为它建索引。`gm_thrid`
  （`X-GM-THRID`）和 `in_reply_to_hdr` 当初也是这样先存下的，[会话](#会话)分组用的就是它们：已有的邮件
  不用重新取头。
- 索引只为现有查询而建：每条索引都让同步的每次插入、删除多一棵 B 树要改。按账户整体列出邮件的索引已
  删除，多账户合并视图（`list_inboxes` 与统一文件夹的 `list_unified`）复用各文件夹 / 标签索引分页；
  统一的 Flagged 用 `messages_flagged`，Gmail 已归档的邮件沿 All Mail 的 `messages_folder_date` 逐封排除带 INBOX、Sent、
  Drafts 标签的，几乎没有归档邮件时会扫完 All Mail。

**计数。** `folders.unread_count` / `total_count` 由 `messages` 上的触发器维护（插入、删除、
`\Seen` 变化各 O(1)），不论变化来自同步、本地操作还是级联删除，写入方都不用记得刷新。标签的计数由
`message_labels` 和 `messages` 上的另一组触发器维护，每次变化 O(标签数)，见
[位置与标签](labels.md#存储)。

**跨账户约束。** 引用其他账户内数据的行用 `(id, account_id)` 复合外键（`messages`、`pending_ops`
→ `folders`），数据库层面就不可能把账户 A 的邮件挂到账户 B 的文件夹下。`ON DELETE SET NULL` 的关联
（如 `drafts.reply_to_message_id`）没法用复合外键，因为 SET NULL 会连 `account_id` 一起置空，这类
关联由 repository 校验。

## 会话

一个会话是同一账户里属于一起的邮件，不论在哪个文件夹：收件箱里的来信，和已发送里自己的回复。分组在 store 里做并存下来（`messages.thread_id` → `threads`），不由前端按已加载的行现算：前端只看得到列表读出的那几页，别的文件夹里的看不到，会话的大小还会随翻页变；列表要按会话分页，也得有一个存下来的 id（#556）。

- **Gmail**：`threads` 一行是一个 `X-GM-THRID`（`UNIQUE (account_id, gm_thrid)`），不看邮件头。Gmail 自己会拆开、合并会话，跟着它才和网页版一致。
- **普通账户**：同一会话的邮件要满足两条，一是互相引用（Message-ID、In-Reply-To、References 里有共同的 ID），二是主题说的是同一件事。例如有人回复"午饭"这封旧信，把主题改成"晚饭"另起话题：它引用了旧信，但不进"午饭"的会话，而是新开一个；之后回复"Re: 晚饭"的都跟着进"晚饭"。只按引用分的话，新话题会混在旧会话里，列表上一行代表整个会话，归档、删除这一行会把不相干的邮件一起带走（#571）。Gmail、JMAP（RFC 8621 第 3 节）也是这样分的。
  - **主题说的是什么**（`catmail_types::base_subject`）：去掉回复和转发的前缀（`Re:`、`Fwd:`、`AW:`、`WG:`、`回复：`、`转发：`、`RE[2]:` 等，可重复，半角全角冒号都认）、正文前面的方括号标签（邮件列表的 `[list]`、网关的 `[EXTERNAL]`；标签后面没有内容时不去）、结尾的 `(fwd)`，合并空白，转成小写。做法取自 RFC 5256 的 base subject，前缀表多了几种语言。"Re: [list] 午饭"和"午饭"是同一件事，"晚饭 (was: 午饭)"是另一件。没有主题、或只有前缀的，说的是空串，彼此算同一件事。写回复和转发时判断"是否已有前缀"用的是同一张表（`has_reply_prefix`、`has_forward_prefix`）。
  - **怎么存**：`threads.subject` 是这个会话说的事（Gmail 上为 NULL）。`thread_refs` 记下账户里见过的每个 Message-ID 属于哪些会话，包括邮件自己的，和它在 In-Reply-To / References 里提到的（被提到的那封存没存都记）。同一个 ID 在每个主题下至多一个会话，所以主键是 `(account_id, message_id_hdr, thread_id)`。
  - **存一封邮件时**（`Messages::thread_of`）：在它的这些 ID 所属的会话里，只找主题相同的。没有就新开一个；有就加入。
  - 找到几个时（回复先于原信存下，或一封信同时提到两个会话），把它们并进 id 最小的那个，邮件行和 `thread_refs` 一起改。所以结果与到达的先后、所在的文件夹无关。合并只发生在主题相同的会话之间，被主题分开的不会再并回去。
  - 没有任何 ID 的邮件自成一个会话。
  - 主题相同但没有引用关系的不合并；改了主题又改回去的回复，只要还引用着旧信，回到旧会话。`THREADID`（RFC 8474）没有用。
  - 只并不拆：起连接作用的那封删掉后，其余的仍在一个会话里。同一 Message-ID 的副本（两个文件夹各一封）在同一个会话里各是一行，显示时合不合由前端定，行从不合并。
- **与存入在同一个事务里**：`Messages::upsert` 插入一行后立即分组（`group_new`），读不到"存了还没分组"的行。Gmail 上被别的客户端移走的行换位置、不换会话。
- **随最后一封邮件删除**：会话的最后一行删掉时，触发器 `messages_thread_delete` 删掉 `threads` 行，`thread_refs` 随它级联，不论是谁删的（同步、本地删除、文件夹或账户删除、UIDVALIDITY 重建）。会话只要还有一封邮件，它提到过的 ID 就都还认得。`ThreadId` 和 `MessageId` 一样不跨重建：文件夹重建后重新分组，得到新的 id。
- **已有的邮件**：迁移 `0003` 只加表和列，旧行由 `Store::open` 在迁移之后补上（`Store::group_stored`，每批调 `Messages::group_some`），用的就是存入时那段代码和已经存下的头，不取任何东西。每 2000 行一个事务，中途被杀下次打开接着做；补完之后每次打开只在 `messages_thread` 里查一下有没有 `thread_id` 为空的行（空值排在这棵索引的最前面）。
  - 没有写成迁移里的一步：迁移里跑 Rust，跑的是今天的代码对着当年的 schema，以后这几张表一改，从旧版本直接升上来的库就会坏，除非把当年的分组代码另存一份。放在迁移之后，永远是今天的代码对今天的 schema。
  - 实测（release）20 万封的库补一次约 4.4 秒，只在升级后第一次打开时发生；没有可补的行时不影响打开。
- **读**：`Messages::conversation`（`MailClient::conversation`）返回一封邮件所在会话的所有行（`ConversationMessage`：摘要加上它的 Message-ID，前端靠后者认副本），旧的在前；`MessageSummary.thread_id` 让列表认出同一会话的行。去掉已删除和垃圾邮件、把副本显示成一封，是前端显示时的事。
  - **变化怎么通知**（#566）：一封邮件到达任何文件夹都可能改变别的文件夹里显示的东西，分两种情况。
    - 并会话会改写别的文件夹里的行（它们的 `thread_id` 变了）：`Messages::join` 把这些行所在的文件夹记进 `touched_folders`，同步照常为它们发 `MessagesChanged`，按 `thread_id` 分组的列表因此会重读。`touched_folders` 的含义由此从"Gmail 上显示这封邮件的标签"放宽为"除了被改的那个文件夹以外，显示的东西变了的文件夹"。只有普通账户会并会话，行所在的文件夹就是显示它的全部地方。
    - 单纯加入不改别的行，也不为别的文件夹发事件：列表里一行代表的是会话在**本文件夹**里的那几封（操作也只作用于它们，见 #556），别处多一封不影响它。显示整个会话的阅读器则在同账户任一文件夹变化后重读（`MailClient::conversation` 是一次索引查找）；没有为它另设"会话变了"的事件，因为会话的 id 在合并时会消失，事件得带上所有受影响的邮件才说得清。
- **代价**：每封新邮件多三四条语句（查 ID、建会话、记 ID、写 `thread_id`），多改 `messages_thread`、`thread_refs` 的主键和 `thread_refs_thread` 三棵 B 树，实测每封约 20 µs。
- 两张表都由缓存的邮件头推出来，备份时属于缓存（`schema/backup.rs` 的 `CACHE`），不带邮件的备份里没有。

## 列表顺序与分页

文件夹列表和搜索结果都按日期倒序，日期相同时按 `id` 倒序（存入的先后），没有日期的排在最后
（`NEWEST_FIRST`）。翻页用游标（`MessageCursor`：最后一行的日期和 `id`），下一页是排在它之后的行：
键唯一且不变（`uid` 不行：本地移动过来的行在服务器给出新 UID 之前为空），所以上一页之后顶上新来或
删掉的行不会让下一页重复或漏行。

`date` 可以为空，而 SQLite 的行值比较遇到 NULL 得到 NULL。手写的 `date IS NULL OR …` 条件会让查询
放弃索引的范围查找，从文件夹的第一行走起，和 OFFSET 一样越翻越慢。所以排序键是虚拟生成列
`list_date`（`date`，没有日期时为 `i64::MIN`），从不为空。

文件夹的一页数据通过在 `messages_folder_date (folder_id, list_date)` 索引上做两次倒序定位取得（该索引末尾隐含 `rowid` 即 `id`，无需重复建列）：首先定位游标当前日期下 `id` 更小的行（`Page::same_date`，定位键为 `(folder_id, list_date, rowid)`），如果不足一页，再定位更早日期的行（`Page::older`）；首次查询没有游标时绑定 `(i64::MAX, i64::MAX)`。没有合并写成单个行值条件 `(list_date, id) < (…)`，是因为 SQLite 面对该条件时只会用 `list_date` 做索引定位，然后逐行扫描并跳过同日期下所有 `id` 更大的行——当文件夹里有几万封同一时间戳（或都缺少日期）的邮件时，越往后翻页越慢，甚至慢于 `OFFSET`。测试套件包含对同日期邮件列表头尾翻页 SQLite 虚拟机步数的直接对比。

**按标记过滤。** All、Read、Unflagged 取的是大多数行，照上面在列表自己的索引上分页，读到一页就停。Unread、
Flagged 通常只取几行：不足一页时，列表的索引要读到头才知道没有更多了，20 万封的文件夹每次重读约 44 ms。
所以这两种换一棵只有这些行的索引（`Page::sparse`）：未读是部分索引 `messages_unread (folder_id, list_date)
WHERE flags & 1 = 0`，带旗标的用"已加星标"那棵 `messages_flagged`（按账户，再看文件夹）；Gmail 的标签从它
账户的"所有邮件"里找未读的 / 带旗标的，再查标签行。实测都在 1 ms 以内。

- 条件要在 SQL 里写成字面量（`m.flags & 1 = 0`），和索引的 `WHERE` 一样：绑定参数的 `flags & :mask = :want`
  SQLite 无从判断部分索引里有它要的所有行。
- `also`（视图里已显示、之后被改掉的行）若和过滤写成一个 `OR`，查询就退回列表的索引；所以是 `UNION ALL` 的
  另一路，先读 id 列表再逐个按 id 查（`CROSS JOIN`），只排序这几行。有测试看每种页的查询计划。
- 代价：`messages_unread` 让未读邮件的每次插入、删除、标记变化多改一棵 B 树。14 万封、一半未读时批量插入慢约
  7%（14.4 → 15.5 s）；真实邮箱里旧邮件几乎都已读，代价随未读的比例变小。
- 没解决的：账户里未读（或带旗标）的邮件大多不在这个列表里时，仍要读完它们：比如"所有邮件"里有几万封未读的
  订阅邮件，而 INBOX 标签里只有几封未读。这时和以前差不多。"已加星标"本身就是 `messages_flagged`，过滤照常。

**按会话分页（`Messages::list_conversations`，#553）。** 一行一个会话：会话在这个列表里、又通过了过滤的邮件中最新的那封，带上会话在这个列表里的其余邮件（`ConversationRow`：`message` 是这一行自己的那封，`others` 是其余的，新的在前）。

- **还是那些行、那个顺序，只是去掉了不是"最新"的**：每条分页语句多一个条件 `NOT EXISTS`（同会话、同在这个列表里、通过过滤、排得更靠前的另一行；`newest_of_its_conversation`，沿 `messages_thread` 查）。所以游标的含义和按邮件列时完全一样，上面的两次定位、稀疏索引、`list_merged` 的合并都不用改，新来一封回复只是让旧的那行不再是"最新"。没有另存"会话在某文件夹里的最新一封"：那要在每次存入、删除、移动、改标签时维护。
- **"在这个列表里"按列表各自的条件算**（`Page` 的 `listed`）：文件夹是 `folder_id`，Gmail 标签是 All Mail 里带这个标签的，Starred、已加旗标、Archived 各用自己的条件。已发送里的回复不在收件箱的列表里，不算进这一行，对行的操作也就动不到它（#556）。
- **其余邮件一页取一次**（`Page::others`）：拿这一页各行的 id 沿 `messages_thread` 取同会话、同在列表里的别的行，不是每行一条语句。
- **过滤时**行是通过过滤的最新一封（Unread 下是最新的未读），`others` 仍是会话在列表里的全部：一行代表的范围不随过滤变。
- 搜索不分组，结果本来就跨文件夹；CLI 和 MCP 用按邮件列的调用（`list`、`list_merged`），照旧一行一封。
- **按邮件列和按会话列是两组调用**（`list` / `list_conversations`，`list_merged` / `list_merged_conversations`），返回的类型不同：一封邮件（`MessageSummary`）不带"这一行还代表谁"，只有按会话读出来的行（`ConversationRow`）带。两组调用走同一段分页代码，只在用哪条语句、要不要取其余邮件上不同（`Listed`）。

搜索先由 FTS 取出全部匹配再排序，用不上索引，游标只是过滤，所以一个行值条件（`AFTER`）就够了。排序只带
id 和 `list_date`，截到一页之后才为这一页取摘要（标签子查询、地址这些列）：常见词命中 10 万封时 104 ms →
63 ms，命中少时一样。

## 全文搜索

`messages_fts` 为 contentless FTS5（`contentless_delete=1`），rowid = `messages.id`，列为主题、
发件人（姓名和地址）、收件人与抄送、正文。插入邮件时写入（正文为空），正文下载后在同一事务里删除
并重写这一行；删除邮件（含级联删除）由触发器删除索引。所以邮件头总能搜到，正文只有下载过的才能搜到；
开着[后台预取](bodies.md#后台预取)的前端会在后台把正文取下来，更早的由[问服务器](#问服务器)补上。

**中日韩分词。** unicode61 会把连续的 CJK 文字当成一个词，trigram 又不支持两个字的查询，所以在 Rust
侧预先切分（`crates/catmail-store/src/messages/fts.rs`）：一段连续的 CJK 文字写成相邻双字，后面再跟单字，
如 `季度报告` → `季度 度报 报告 季 度 报 告`。查询时一个字匹配单字，两个字匹配双字，三个字以上变成
相邻双字组成的短语（`"季度 度报 报告"`）；同一段的双字位置连续，所以短语恰好匹配原来的子串，不会
跨段误配。其他文字交给 unicode61（忽略大小写和变音符号，按整词匹配）；全角 ASCII 折叠成半角；混合
文字的词（`iPhone手机`）拆成几段分别匹配。

**查询语法**（`SearchQuery`）：空格分隔的词或 `"短语"` 都要匹配，可加 `from:`、`to:`（含抄送）、
`subject:` 前缀。每个词都放进 FTS5 字符串里，用户输入不会被当成 FTS5 语法。结果按日期倒序。

**每封邮件一条结果**：搜索的是邮件行，不按 Message-ID 合并（`SEARCHED`）。普通账户上不包括 `all`、
`flagged` 角色的文件夹：Dovecot 等可以配置虚拟的 `\All` / `\Flagged` 邮箱，只汇集其他文件夹，每封邮件在
别处都有一行（视图 `gathering`，问服务器时也用它）；用户指定在其中搜索时照常。Gmail 上"所有邮件"是位置，照常搜索；在标签或"已加星标"里
搜索，范围与它的列表相同（"所有邮件"里带这个标签、或带 `\Flagged` 的）。

### 问服务器

预取受每日预算限制，正文没下载的邮件按正文搜不到。`MailClient::search_server` 用同一段文字问服务器，返回
服务器找到、正文还没下载的邮件 id（`search::on_servers`）；前端把它们放进 `SearchQuery.found_on_server`，
`Messages::search` 里与 FTS 的匹配取并集（`OR m.id IN json_each(:found)`），账户、文件夹的范围照旧。

- **命中当过滤条件，不当另一批结果。** 考虑过返回补充的摘要让前端合并：补充的邮件日期散在各页，并进已显示的
  页会打乱顺序和下一页的游标；事件来了重读本地结果，补充的又丢了。现在排序、分页、事件后重读都走同一条 SQL，
  引擎也不用缓存搜索结果。正文已下载的不要：本地 FTS 为准。每个文件夹最多取正文没下载的里 UID 最高的 1000 封（先
  过滤再截断：否则最新的 1000 封正文都在时，要补的旧邮件一封也留不下），一个到处都有的词不至于让每次读结果都
  带上几万个 id。
- **范围与本地搜索相同**（`Folders::searched_on_server`，账户和文件夹范围都在 store 里定）：
  - 普通账户搜每个可选中的位置（排除 `gathering`）；Gmail 搜“所有邮件”、垃圾邮件、已删除三个位置；指定
    文件夹时只搜该文件夹，Gmail 的标签和“已加星标”搜“所有邮件”。没有正文缺失邮件的文件夹直接跳过，省下
    两个来回和服务端扫描。
  - 按 `LOCATION_ORDER` 逐个只读 EXAMINE 再 `UID SEARCH`，UIDVALIDITY 与本地不同的跳过。搜索连接上已只读
    打开着的文件夹（上次最后搜的）排到最前、复用不重开（`Session::examined_mailbox`，条件见
    [协议 / 连接池](protocol.md#连接池)）：只搜一个文件夹时第二次起免 EXAMINE，Gmail 两三个位置每次少
    一次。
  - 结果 UID 在同一 UIDVALIDITY 下映射回本地行（`Messages::without_body`）；服务器有但本地尚未同步的
    忽略，交给同步。全部文件夹都搜时可能耗时几秒，但本地结果会先显示，不必等它。
- **查询翻译**（`Session::uid_search_text`）：查询解析在 `catmail-types`（`SearchTerm::parse`），本地和服务器
  共用。普通 IMAP 每个词一个键（隐含 AND）：`TEXT`，`from:` → `FROM`，`to:` → `OR TO … CC …`，`subject:` →
  `SUBJECT`；服务器按子串匹配。Gmail 用 `X-GM-RAW`，写成它自己的语法（`"词"`、`from:"…"`、`{to:"…" cc:"…"}`、
  `subject:"…"`），与网页版的搜索一致：按词匹配，中文先分词，词中间的片段（"长桥证券"里的"桥证"）和英文
  前缀都搜不到（#222 验证），本地 FTS 的双字切分能搜到；正文没下载的邮件 Gmail 补到的会少一些，可以接受。
  有非 ASCII 字符时加 `CHARSET UTF-8`，文字用字面量发送。
- **按问候语认出的服务器**（`TextSearch`，2026-11 在真实服务器上验证，见 #222）：
  - QQ 邮箱（含企业邮，问候语以 `QQMail ` 开头）无视 `TEXT`（`TEXT x`、`NOT TEXT x` 都返回整个文件夹），
    也不读 SEARCH 里的字面量，把 `{n}` 本身当成要搜的文字。所以不带字段的词写成 `OR BODY … OR SUBJECT … OR
    FROM … OR TO … CC …`（正好是本地搜索的几列），非 ASCII 文字用带引号的 8 位字符串（不合 RFC 3501，只对
    QQ）。英文按整词匹配，中文按子串。没有为它把所有服务器都改成 `BODY` 等的 OR：没有 LITERAL+ 的服务器上
    每个字面量都要多一个来回，`TEXT` 只要一个。
  - Coremail（网易 163、126 等，问候语以 `Coremail ` 开头）的 SEARCH 除了 Message-ID 什么文字都搜不到，也
    不报错，只回空结果：不问它（只在第一个文件夹 EXAMINE 之后就停），省下每个文件夹两个来回。按 Message-ID
    找邮件（发送重试前查已发送、草稿上传后定位）不受影响。
  - iCloud 是标准的（`TEXT`、`NOT`、字面量、`CHARSET UTF-8` 都正常，中文按子串、正文解码后搜），不特别处理。
    英文整词匹配，词只按空格和少数标点切开：正文里 `a.b.c` 中的 `a` 本地 FTS 能搜到（在 `.` 处断词），iCloud
    搜不到；QQ、Gmail 也是整词匹配，这类差别接受。
  - 兜底：一个文件夹的邮件全部命中时，用同样的写法再搜一次谁都没有的随机文字（UUID），也有命中就说明服务器
    无视文字，这个账户不再问。没用"把条件取反再搜"：QQ 连 `NOT` 也无视，正常的搜索会被误判。一条连接上通过
    一次就不再查（小文件夹常常全部命中，Gmail 上每次要 300 多毫秒）。
  - **持久记忆与运行时记忆**：在连接阶段通过服务器问候语即可识别出的"不支持文字搜索"标记，会写入数据库 `accounts.searches_text`（在 `connection::connect` 中更新，无论同步、预取、发信还是添加账户，谁先连上谁写入，服务器更换问候语时自动覆盖）。之后 `searched_on_server` 会直接排除该账户，搜索不会为其建立连接或登录，重启引擎依然有效（#223）。我们没有选择把连接和登录拆开让搜索先偷看问候语，因为不值得只为搜索一个调用方去重构所有连接共用的入口。相对地，通过兜底对照搜索才发现的无视文字行为不依赖问候语，只记在内存 `SearchSlot` 中，在当前引擎生命周期内不再询问该账户，不写进数据库。
- **只搜 ASCII 的服务器**（Exchange，含 Outlook.com，#463）：带 `CHARSET UTF-8` 的 SEARCH 会返回 `NO [BADCHARSET (US-ASCII)]`（[MS-STANXIMAP] 写明只支持 US-ASCII），无法搜中文而英文照常。proto 将 `BADCHARSET` 识别为 `imap::Error::BadCharset`，搜索层记入内存 `SearchSlot`（`Searches::Ascii`），当前引擎运行期间含非 ASCII 字符的搜索（`needs_charset`）不再向该账户发命令（规则的预览与应用同样适用，见[规则与屏蔽](rules.md#条件)），纯 ASCII 搜索照常发送。识别依据是标准的 `BADCHARSET` 响应码而不是服务器问候语，因此适用于任何有同样行为的服务器，同样只在内存中记住而不落库。**严禁退回不带 CHARSET 或声明 US-ASCII 再发中文**：那样 Exchange 不报错而直接返回空结果，导致规则误判（见[规则与屏蔽](rules.md#条件)）。我们暂不改用 Microsoft Graph 的 `$search`（支持 Unicode）：那需要额外申请 `Mail.Read` 权限，且 Graph 结果需要再映射回 IMAP UID。界面对此类服务器不做单独提示（Coremail 不支持文字搜索也不提示），本地 FTS 结果照常显示。
- **服务器不支持也不算错。** 拒绝 SEARCH（`BADCHARSET` 或 NO / BAD）就不再搜这个账户的其他文件夹（每个都会拒）；
  打不开的文件夹跳过；连不上、断线只记日志。登录被拒或超限的账户不去问（每次都算一次失败的登录）：同步记下的看
  `Engine::waits_out`，搜索自己遇到的（同步之后密码才失效）记在 `SearchSlot` 里，等之后一次完整同步成功才再问，和预取
  一样。前端拿到的
  永远只是"多了哪些"，离线时就只有本地结果。Dovecot 没装全文搜索插件时按子串搜，中文、GBK 正文都能搜到（真实
  Dovecot 测试覆盖）。
- **连接**：每个账户一条搜索专用的连接（`SearchSlot`），不用连接池（池里两条留给打开邮件）。空闲 2 分钟关掉，
  连着搜几次不用每次登录。调用方丢弃 future 就是放弃这次搜索（`search::Abandoned`，`Runtime::run` 的任务不随
  future 取消，所以由丢弃时的 guard 置位）：引擎做完手上的命令就停（EXAMINE 之后、开始搜正文之前也看一次，没有索引的
  服务器上那是扫一遍整个文件夹；全部命中时的随机文字对照之前同样看一次），把连接让给下一次；不中途丢弃连接，免得每停
  一次输入都重新登录。考虑过引擎里一个"最新搜索"计数让新搜索作废旧的：那样同一引擎的两个调用方（第二个窗口、
  以后的 IPC 前端）会互相取消，"哪次搜索是当前的"也要在前端和引擎各记一份。账户删除时取消并关掉连接。
- **提前连接**（`MailClient::connect_for_search`，`search::connect_ahead`）：
  - 第一次搜索的大头是登录（日志里 Gmail 约 1.8 s、QQ 约 0.5 s，EXAMINE + SEARCH 每个文件夹约 0.8 s），
    本地结果显示后还要等 1 秒才问服务器，正好用来提前登录。
  - 为 `searched_on_server` 会问到的账户登录进 `SearchSlot`，登录期间持锁：此时开始的搜索直接等它连好
    复用，不另开连接。连接走同一个 `pool::on_session`（已开着的不动，睡前建的换掉；正在被搜索占用的
    `try_lock` 跳过；登录被拒或超限同搜索一样记录；不支持文字搜索的服务器在连接时已写入库，不再列出）。
    无人使用时仍空闲 2 分钟关闭。
  - GUI 仅在搜索框获得焦点时触发（开始输入再连只有 1.2 秒，不够 Gmail 登录）；CLI 的 `search --server`
    立即查询，用不着提前连接。
- **前端**：GUI 的本地搜索结果显示 1 秒后再问服务器（`SERVER_SEARCH_DELAY`），结果到了、来源没变就重读一次
  （`ListModel::found_on_server`），之后翻页和事件重读都带上；失败时什么也不做。等这 1 秒是因为放弃的搜索仍要
  做完手上的命令（没有索引的服务器上是扫一遍整个文件夹的正文），下一次要等它：输入中的停顿（200 ms）不去问，
  代价是服务器结果晚到约 1 秒。只在按 Enter 时问也考虑过，但那样不再是默认就问。CLI 用 `catmail search --server`。

## BlobStore

内容寻址：`<data>/blobs/ab/cdef…`（SHA-256），相同内容只存一份。DB 只存 hash，没有 blob 表。

- 写入先进 `blobs/tmp`、fsync 后 rename，读者看不到半成品。
- rename 从不覆盖已有文件（`persist_noclobber`）：同一内容可能被两次下载同时写入，而 Windows 上覆盖
  一个正被别人覆盖或打开的文件会失败。目标已存在说明别人已经存好了，刷新 mtime 即可。

**GC 约定。** 从 `put` 返回到引用它的数据库行提交之间有一个窗口，而且 `put` 可能返回一个早已存在的
hash。因此只删除"没有被任何 `*_blob_hash` 列引用，**并且** mtime 早于宽限期"的文件，删除前再查一次
mtime。宽限期要远大于任何写事务的时长；`put` 遇到已存在的 blob 会刷新 mtime，宽限期重新计时。

**实现**（`BlobStore::collect_garbage`，由 `catmail-core` 的 `Storage::collect_garbage` 调用，入口
`MailClient::collect_garbage` / `catmail gc`）：先在一个
读事务里取出所有引用（`Db::blob_references`；有测试枚举所有 `*_blob_hash` 列，漏加会失败；正文的引用从
部分索引 `message_bodies_raw` 里读，不碰正文的行，也有测试看查询计划），再遍历
目录找出未引用且足够旧的候选，逐个在写锁下重查 mtime 后删除。`put` 刷新或创建 blob 时持有同一把锁
的读锁，"GC 判定为旧"与"`put` 刚刚刷新"不会交错。宽限期 1 小时；`tmp` 里中断写入留下的旧文件一并
清理。删除账户、UIDVALIDITY 变化等删除邮件之后，它们的 blob 由下一次 GC 回收，数据库文件里腾出的页也在
这时交还（`Store::release_free_pages`，见 [SQLite](#sqlite) 的 `auto_vacuum`；交还了多少只记日志，不进
`GcReport`）。

**谁来运行。** `catmail gc` 打不开别的前端正占着的数据目录，所以长期运行的前端让引擎定期运行
（`MailClientBuilder::collect_garbage_every`，`gc.rs`）：打开后最多 5 分钟第一次（不与启动时的同步
抢，也赶在只开一会儿的窗口关掉之前），之后按给定间隔。GUI 和 `catmail watch` 每 6 小时一次。

**备份配合。** 备份读取数据库快照引用的 blob 期间会通过 `BlobStore::pinned` 计数钉住 blob，阻止同时运行的 GC 删除任何文件（完整备份耗时数分钟，使用计数而非长期持有读锁，避免阻塞正文的并发 `put` 和 `refresh`）；恢复校验与钉住机制详见[备份与恢复](backup.md#备份)。

## 数据目录权限与交接文件

- **目录所有权与权限**：新建数据目录时仅允许本用户访问（Unix 上为 `0700`）。对于已存在的目录，不强行修改权限（可能是用户自定义位置），但权限宽于 `0700` 时记一条警告；目录必须属于当前用户，否则拒绝打开（`Error::DataDirNotOwned`），防止他人在共享目录提前放置符号链接（指向本人目录的符号链接照常可用）。
- **内部文件收紧**：不依赖外层目录权限。`catmail.db` 及其 WAL 文件权限为 `0600`；`blobs/`、`blobs/tmp`、`handoff/`、`remote-images/` 为 `0700`（已存在时在打开阶段收紧），blob 文件与交接文件本身为 `0600`。Windows 平台继承父目录 ACL。
- **`handoff/` 清理**：前端不直接写该目录，而是调用 `MailClient::hand_off` 创建 `0600` 文件（供系统浏览器打开邮件页面等）并顺手清理超过 10 分钟的旧文件。`MailClient::open` 拿到独占锁后会清空并重建 `handoff/`（持锁保证此时没有前端在写；不在关闭时清理是因为外部程序可能仍在读取，且 macOS 退出时不执行析构）。

## 凭据

`SecretStore` trait，默认 `KeyringSecrets`（`keyring` 4：Linux Secret Service / macOS Keychain /
Windows Credential Manager），service 为 `catmail`，键为 `account:{email}:{随机 uuid}`，存在
`accounts.secret_key` 列。macOS 本地签名构建在编译时带 `CATMAIL_LOCAL_KEYCHAIN=1`，改用同一接口的
`LocalKeychainSecrets`：密码存在 `$HOME/Library/Application Support/Catmail-Local-Build/accounts.keychain-db`
（私有 keychain 文件，不放在 `~/Library/Keychains` 里，避免 macOS 的 `partition_id` ACL 随 CDHash 变化；
见[打包](packaging.md#macos磁盘映像)）。本地钥匙串打不开或删除失败时直接报错，不回退到 login keychain。随机键保证不同数据目录的凭据互不覆盖。条目里存的是密码，或 OAuth 账户的 refresh
token，看 `accounts.auth`（`password`，或服务商 `microsoft` | `google`，见 [OAuth 登录](oauth.md)）。之后添加的发件身份（`identities`，见
[发信](sending.md#发件身份)）各有自己的密码，键为 `identity:{email}:{随机 uuid}`，规则相同；随账户建出的
那个身份没有自己的条目（`secret_key` 为空），用账户的密码。

- 添加：先写密钥，再插入行；插入失败则删除刚写的密钥（`catmail-core` 的 `Storage::insert_with_secret`）。
  和 blob 是同一条规则：行引用的东西先存好，再写行（`catmail-core/src/engine/storage.rs`）。
- 删除：`DELETE … RETURNING secret_key` 原子地删行并取得键，再删密钥。删除账户时在同一个事务里先读出
  它的身份自己的键（身份随账户级联删除），再一并删掉。
- 改写：OAuth 账户的 refresh token 被服务商换掉（Microsoft 每次刷新都换）或用户重新登录时，原地改写条目
  （`Storage::set_secret`）。access token 不进 keyring，只在内存里（见 [OAuth 登录](oauth.md#凭据与存储)）。
  删除账户时拿着它的 token 缓存的锁删条目，刷新不会在删除之后把条目写回来。
- 重新输入密码（`MailClient::set_account_password` / `set_identity_password`）：密码在服务商那里改了，或条目
  不在了（数据搬到另一台机器，见[备份与恢复](backup.md#凭据)）。`Verify::Login` 先用新密码登录（账户只登 IMAP：
  配置没变，SMTP 不通不该拦着收信；身份登它的 SMTP），成功才原地改写条目，键不变，行不动。账户和身份
  的写入是同一套（`Storage::replace_secret`）：写完再读一次行，行不再指着这个键（刚被删掉）就把条目删回去。
  不拿 token 缓存的锁：那把锁防的是刷新在删除之后把 refresh token 写回来，密码账户没有刷新，写的人自己善后
  就够了，锁只管 OAuth。之后清掉"登录被拒"的状态、把等着的发信提前、叫醒
  后台同步（`Engine::signed_in_again` / `identity_signed_in_again`）。OAuth 账户和用账户登录的身份没有自己的
  密码，是 `InvalidInput`。
- 读不到：行在、条目不在时是 `Error::NoPassword`（`ErrorKind::Auth`），和服务器拒绝密码一样算
  `login_rejected()`：后台同步等着不重试，前端给出"输入密码"。

任何能看到这一行的人也一定能看到它的密钥，所以并发删除不会留下孤立凭据。唯一的残留窗口是进程恰好
在"写密钥"与"插入行"之间崩溃，只会留下一条无害的孤立条目。

待办：无 Secret Service 的环境（无界面的服务器）读 systemd 的 credentials，见 [MCP / 无界面服务器的密码](mcp.md#无界面服务器的密码)。
