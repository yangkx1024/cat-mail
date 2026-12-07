# 备份与恢复

[← 架构](../architecture.md)

> 状态：第 1 期（重新输入密码）、第 2 期（设置备份与恢复）、第 3 期（口令加密、带密码）和第 4 期（完整备份、
> 进度与取消）已实现；自动备份是设计、尚未实现，见[分期](#分期)。几处取舍和没选的做法记在[决定](#决定)。

把一个数据目录里服务器上没有的东西（账户、发件身份、规则、屏蔽名单、草稿、没发出的邮件、设置、主题）存成一个文件，
之后在本机或另一台机器上恢复；可选带上已下载的邮件和密码。

## 范围

要解决的两件事：

- **搬家**：换电脑、重装系统后不用逐个重配账户和规则。[规则](rules.md#代价)里"第二期的导入导出解决搬家"由这里解决；
  规则自己的导入导出只剩和 Gmail 的 `mailFilters.xml` 互换。
- **找回**：删错了账户（规则、草稿随账户级联删除）、数据库损坏、升级后想退回旧版本。

不做：

- **不是邮件归档。** 邮件以服务器为准，本地是缓存：正文按每日预算预取，大附件打开时才下载，原文只为整封取下的邮件
  保留（见[正文与附件](bodies.md)）。备份里的邮件不保证完整，不能指望它在服务器丢信之后找回邮件。导出 mbox / eml
  是另一个功能，要先把每封信取全。
- **不合并。** 恢复是整体替换数据目录，不把备份里的某个账户并进现有数据：那要重映射所有 id（账户、文件夹、规则
  的目标、草稿的身份），而搬家和找回都用不上。
- **不上传。** 文件放在哪里（移动硬盘、网盘同步的文件夹、NAS）由用户决定，catmail 不连任何备份服务。
- **不给 MCP。** 备份里是全部邮件和配置，恢复会替换全部数据，agent 都不该碰。
- **不带 OAuth 的 refresh token**，见[凭据](#凭据)。

## 备份什么

| 内容 | 在哪 | 服务器上有吗 | 设置备份 | 完整备份 |
|---|---|---|---|---|
| 账户、发件身份（服务器地址、端口、登录方式） | `accounts`、`identities` | 没有 | ✓ | ✓ |
| 密码（账户的、发件身份的） | 密钥环 | 没有 | 设了口令才带 | 设了口令才带 |
| OAuth 的 refresh token | 密钥环 | 重新登录即可 | 不带 | 不带 |
| 规则、屏蔽的发件人 | `rules`、`blocked_senders` | 没有 | ✓ | ✓ |
| 草稿和它们的附件 | `drafts`、`draft_attachments`、`draft_uploads`、blob | 多数有副本 | ✓ | ✓ |
| 没发完的邮件 | `outbox`、blob（MIME 快照） | 没有 | ✓，恢复时[扣下](#发件箱恢复后扣下) | 同左 |
| 文件夹 | `folders` | 有 | 只留名字和角色，游标清空 | ✓ |
| 邮件头、标签、正文、附件、搜索索引 | `messages`、`message_labels`、`message_bodies`、`attachments`、`messages_fts`、blob | 有 | 不带 | ✓ |
| 预取的用量和失败记录 | `prefetch_usage`、`prefetch_failures` | — | 不带 | ✓ |
| 还没回放的本地改动 | `pending_ops` | — | 不带 | ✓ |
| 设置、导入的主题、MCP 令牌（只有哈希） | 配置目录：`settings.json`、`themes/`、`mcp-tokens.json` | 没有 | ✓ | ✓ |
| 远程图片缓存、日志、`handoff/`、锁、`gui.sock`、`settings.json.bad`、开机启动 | 数据目录、系统 | — | 不带 | 不带 |

**两种范围，一种格式。** 两种备份里都是一个真正的 catmail 数据库（同一个 schema 版本）加它引用的 blob，区别只是设置
备份里缓存的表是空的。恢复只有一条路：把库放回去，打开，同步。

- **设置备份**（默认）：几百 KB 到几 MB（草稿的附件、发件箱的快照）。恢复后邮件从服务器重新同步，正文按预算重新预取。
- **完整备份**（`BackupOptions::scope` 为 `BackupScope::Full`）：带上邮件缓存，恢复后不用重新下载，搜索立刻能用。
  大小约等于 `catmail.db` 加 `blobs/`（实测一个日常使用的数据目录：库 135 MB，blob 229 MB、4466 个文件；另有
  96 MB 的远程图片缓存不带）。清单的 `counts.messages` 是里面的邮件数（设置备份是 0）。

设置备份留着 `folders` 的行是因为规则的目标、草稿的远端副本都按 id 引用文件夹，删掉文件夹规则就成了失效的
（`rules_folder_deleted`）。但游标（`uidvalidity`、`uidnext`、`highest_modseq`、`last_synced_at`）必须清空：游标承诺
它以下的邮件都已存下，带着游标而没有邮件，旧邮件就再也不会拉了。清空之后是"LIST 见过、还没同步过"的状态，同步本来
就处理。计数由触发器维护，没有邮件就是 0。

考虑过把设置备份做成 JSON（账户、规则逐条导出）：可读，也能合并。放弃：恢复时要经 repository 重建每一行、重新分配
id，规则指向的文件夹要等第一次 LIST 之后才能按名字对上；每加一列都要记得改导出格式。数据库快照靠迁移向前兼容，
迁移本来就只增不改（见[版本](#版本)）。

设置备份不带 `pending_ops`：它的本地效果在缓存里，缓存没带。代价是备份那一刻离线做的、还没回放的改动恢复后没有了
（常驻的引擎几秒内就回放完，队列通常是空的）。

## 恢复出来的是一台离线了一阵的设备

备份记下的是某一刻的状态，之后原来那台机器可能照常用了很久。恢复后的 catmail 相当于一台从备份那一刻起离线的设备
重新上线，现有的规则已经让其中大部分安全：

- **邮件缓存**（完整备份）：同步按游标和 UIDVALIDITY 追上，和合上盖子两周再打开一样（见[同步](sync.md)）。
- **操作队列**（完整备份）：UID 在一个 UIDVALIDITY 内不复用，回放前核对 UIDVALIDITY，旧操作要么落在它本来指的那封
  邮件上，要么什么也碰不到（原机器已经做过的移动、删除：没有 UIDPLUS 的服务器上，删除先问目标还在不在，一封都不在就不发 `EXPUNGE`，见[操作队列](op-queue.md)）。和另一个客户端抢先做了是同一种情况。唯一的偏差：之后用户
  改了主意的标记（标已读又标回未读）会被再做一次，接受。
- **草稿的远端副本**：`remote_*` 自带文件夹和 UIDVALIDITY，用之前核对。原机器在备份之后改过的草稿，服务器上会多出
  它后来上传的那份；备份之后发出的草稿恢复后重新出现。不会因此发出任何邮件，接受。
- **规则**：两台机器都在跑时各自执行，动作幂等（见[规则](rules.md#代价)）。

### 发件箱：恢复后扣下

只有发信不幂等。备份时还在排队的邮件，原机器多半在几秒后就发出去了；恢复后照队列再发一次，就是"在用户背后重复
发信"。所以恢复时把每条还没发出的（`!went_out()`：`queued`、`sending`、`failed`）改成 `unknown`，`last_error` 写明是
从备份恢复的。`unknown` 的含义从"断线时不知道发出去没有"扩大到"不知道原机器发了没有"，它已有的三个出路正好适用：
重试（先警告可能重复）、标为已发、取消变回草稿。`accepted`、`unsaved` 的状态不动：它们只差存到 Sent，APPEND 之前能按
Message-ID 查重。查重只在"不是第一次尝试"（`attempts > 1`）时做，所以恢复时把它们的计数至少记成 1：原机器可能在
备份之后已经存过了。扣下的那些被用户标为已发时也一样（`Outbox::mark_sent` 之后计数为 1）：发出去的那台机器多半
也存了 Sent。

这一步在[暂存](#恢复)时对暂存的库做，不在备份时做：备份是忠实的快照，知道自己是恢复的只有恢复。

## 文件

`catmail-2026-12-06-093015.catmailbackup`（日期加时刻，一天里做几份也不重名），一个文件：

- 没设口令：gzip 压缩的 tar，用户可以 `tar tzf` 看、手工取出里面的东西。完整备份用最快的压缩级别：邮件多半
  压不动，默认级别的时间花在白试上。
- 设了口令：整个 tar.gz 再加密（见[加密](#加密)），所有内容都在密文里，包括清单。口令和密码是一回事
  （`BackupOptions::passphrase`）：带密码就加密，加密就带密码，没有"加密但不带密码"的选项。空口令在 core 里就
  拒绝（`Error::InvalidInput`），不只靠前端。清单的 `passwords` 说的是文件里真有密码，不是"加了密"：只有
  OAuth 账户、或密钥环里一条都没有时，加密的备份照样写 `false`，前端不会说密码随备份来。

tar 里按这个顺序（恢复时顺序读，不回头、不落临时文件）：

| 条目 | 内容 |
|---|---|
| `manifest.json` | 格式版本、创建时间、catmail 版本和 commit、schema 版本（`user_version`）、范围、各账户的地址和登录方式、带没带密码、数量 |
| `secrets.json` | 密钥环的键 → 密码（`Db::password_keys`：密码账户的，和有自己登录的发件身份的）。只在加密的备份里；恢复时不加密的文件里出现这个条目一律不认 |
| `config/settings.json`、`config/mcp-tokens.json`、`config/themes/*.json` | 配置目录里列在白名单上的文件 |
| `catmail.db` | 数据库快照 |
| `blobs/<sha256>` | 快照引用的 blob |

- **条目名是白名单，不是路径。** 恢复只认上表的名字：blob 的名字必须是 64 位十六进制，主题文件名不含分隔符；其余条目、
  链接、目录项一律忽略，从不拿条目名去拼路径。
- **blob 自带校验。** 恢复时每个 blob 经 `BlobStore::put` 写入，得到的哈希必须等于条目名。
- 配置目录的白名单（`settings.json`、`mcp-tokens.json`、`themes/*.json`）放在 core，CLI 和 GUI 备份出的文件才一样
  （CLI 不依赖 `catmail-frontend`）。frontend 和 mcp 各有一个测试断言自己的文件名在名单上。macOS 上配置目录和数据
  目录是同一个，所以只能是白名单，不能"整个目录"。

### 版本

- `manifest.format` 是容器的版本；库的版本就是 `user_version`。
- 旧备份恢复到新版本：暂存时 `Store::open` 把它迁移到最新，迁移只增不改保证这条路一直通。测试里留一份
  `0001_init` 时期的备份当样本。
- 新备份恢复到旧版本：拒绝（"备份来自更新的 catmail"），和打开更新的库一样，什么都不动。
- 跨系统：库、blob、设置里都没有路径和系统相关的东西，macOS 的备份可以在 Linux、Windows 上恢复。开机启动是系统的
  状态，不带。

## 凭据

密码只在密钥环里的规则不变：**没有口令的备份里没有任何凭据**，库里只有键名。

- **本机恢复**：密钥环里的条目多半还在，恢复出来的行照旧名字找到它们，OAuth 账户也一样，不用重新登录。
- **条目只按本机存它时的登录沿用**（`Db::rekey_secrets`，暂存时）：备份里键名和服务器地址写在一起，文件不可信。
  有人把备份里某个账户的 IMAP 主机改掉、键名不动，恢复后自动同步就会把本机存的密码或 OAuth access token 发到
  那台主机，而确认对话框只显示邮箱地址。所以恢复出来的每个键，只有本机现有的库也点了同一个键名，而且备份要把它
  的密码发去的每一处登录（协议、认证方式、用户名、主机、端口、加密方式）本机的库里都有，才沿用；否则这一行换一个
  新键名，密钥环里没有对应的条目，照"换了机器"那样重新输入密码或重新登录。账户的键还管着"用账户登录"的发件身份
  的 SMTP，一并比。
  - 换下来的旧键是"旧库有、新库没提到"的，换入时照常从密钥环删掉。
  - 本机的库读不出来（损坏）时没有可比的，全部换新键名：恢复后每个账户都要重新输一次密码。旧条目留着不删：
    键名是随机的，就是因为多个数据目录共用一个密钥环，凭文件里写的名字去删会删到别的数据目录的凭据。
  - 账户的服务器和用户名在 catmail 里没有就地修改的入口，所以"同一个键名、不同的服务器"不会是 catmail 自己写出
    来的，日志里记一条 warn。
  - 这只管"用户什么都没做，凭据就发出去"这一条路。恢复后用户自己把密码输进去、发到备份里写的主机，和钓鱼是
    一类，不在这里拦；口令加密让带口令的备份改不了。考虑过强制加密（忘了口令就恢复不了，每次备份都要
    输口令，自动备份没人输）和对不上就拒绝恢复，都没采用。
- **换了机器、或条目没了**：账户显示登录问题。OAuth 账户有"重新登录"（`Error::Reauthorize`）；密码账户读不到
  密码是 `Error::NoPassword`（算登录被拒），用**重新输入密码**补上（`MailClient::set_account_password`、发件身份
  `set_identity_password`，先登录验证再写密钥环，见[存储 / 凭据](storage.md#凭据)；GUI 在侧栏的登录问题上和
  Settings › Accounts 给入口，CLI `catmail account password` / `identity password`）。以前只会说"remove it and
  add it again"，而删掉账户会带走它的规则。这个功能和备份无关也该有：用户在服务商那里改了密码，以前同样只能
  删了重加。
- **带密码**（设了口令才行）：应用专用密码、授权码大多只在生成时显示一次，QQ 重新生成还要短信验证，五个账户搬一次家
  很费事。备份时从密钥环读出密码账户和发件身份的密码写进 `secrets.json`（密钥环里已经没有的那条跳过、记日志：
  那个账户本来就在报登录问题）。恢复暂存时每条密码写进密钥环的**新键**
  （`account:{email}:{新 uuid}`），再把暂存库里的 `secret_key` 改成新键：先存密钥、再写行，和添加账户同一条规则；
  不和现有的行抢同一个键，明文也不落盘。
  - 带来密码的行不走"只按本机的登录沿用"那一步（`Db::rekey_secrets` 的 `brought`）：它的密码就是备份里的，
    发到备份里写的服务器。本机同一个账户原来的键成了"旧库有、新库没提到"的，换入时删掉。所以在本机恢复一份
    带密码的备份，用的是备份里的密码，不是之后在本机改过的那个。
  - 只认暂存库里的行点了名、而且是密码登录的键（`SecretUses::password_of`）；`secrets.json` 里别的键不理。
  - **换入了一半的不算放弃。** 数据库已经换入、blobs 还没换完时（有 `ready`、暂存的库已不在），线上的行引用
    的就是这些新键：这时再暂存另一份备份，`discard` 不删它们。
    删 `restore/` 的地方（换入完成后、丢弃暂存时）都先单独删掉 `restore/made`，再删整个目录：目录删到一半（`ready` 没了、`made` 还在）时中断，
    下次启动会把它当成放弃的暂存、照名单删键。
  - **放弃的暂存不留密钥环条目。** 新键的名字在写第一条之前先落盘（`restore/made`）。暂存失败、被下一次暂存
    替换、或者没有 `ready` 就被下次打开清掉时，照这份名单删（`restore::discard`）；换入完成后名单随 `restore/`
    一起删，条目归恢复出来的行。
  - `backup::check`（`catmail restore --check`）不给密钥环：只数出会带来几条（`Restored::passwords`）。
- **不带 OAuth 的 refresh token。** 重新登录只是在浏览器里点一次；Microsoft 每次刷新都换 token，备份里的那个很快
  作废；Google 的受限权限要求 token 妥善保管，写进一个会被拷来拷去的文件不合适。
- **换掉的行的密钥**：恢复换入之后，旧库有、新库没提到的键从密钥环删除（清单在暂存时算好，随"就绪"标记存下）。
  暂存被放弃时，为它新建的键同样删掉。

### 加密

要的是：口令经内存困难的 KDF 得到密钥，内容分块做 AEAD（可以流式写、流式读，截断和篡改都能发现）。

用 **age 的文件格式**（scrypt 口令接收者，ChaCha20-Poly1305 的 STREAM 分块，64 KiB 一块），自己实现读写
（`client/backup/age.rs`，`Writer` / `Reader` 套在 gzip 外面）：HKDF、HMAC、ChaCha20-Poly1305 用已有的 `ring`，
只新增 `scrypt` 一个 crate（连带 RustCrypto 的 `pbkdf2`、`salsa20`）。格式是公开、审过的；用户不装 catmail 也能
`age -d x.catmailbackup | tar tzf -`，CI 里用 age 命令行互相解一遍。

- **work factor 18**（N = 2^18，r = 8，p = 1：256 MB、约一秒），和 age 工具写的一样。读的时候文件自己报 work
  factor，而内存每加 1 翻一倍，所以超过 20（1 GB）直接拒绝，不去试。
- **只认 scrypt 一个接收者**：给密钥加密的 age 文件（`-> X25519`）不是备份；`age-encryption.org/v2` 报"请更新
  catmail"。
- **口令错和文件坏分得开**：解不开文件密钥是 `Error::WrongPassphrase`（前端据此再问一次）；密钥解开了而头部的
  MAC 不对、或者后面某一块验不过，是 `Error::Backup`（损坏或被截断）。
- **口令只拉伸一次**：`age::unlock` 读头部、跑 scrypt、解出文件密钥（`FileKey`）；`age::Reader` 拿文件密钥读，
  不认口令。头部的 MAC 本来就在文件密钥派生的键下，所以 `Reader` 每次打开照样校验头部：密钥不是这个文件的
  （问过口令之后文件被重写了）是 `Error::Backup`，不是口令错。
- **写失败之后不再写**：一块没写出去（磁盘满），`Writer` 记下来，之后的写（gzip 在 drop 时还会写它的结尾）都
  返回错误。
- **读到文件末尾**：gzip 的校验之后再把密文读完，最后一块带"结束"标记，截断在块边界上也能发现。一块没验过就
  不交出其中任何字节。
- 口令按输入的字节用，不做规范化（和 age 一致）；只拒绝空口令，强度不管。
- 开发和测试构建里 `scrypt`、`salsa20` 按 `opt-level = 3` 编（根 `Cargo.toml`）：不优化时一次要大半分钟。

- 考虑过 `age` crate：不用自己写，但带进来几十个依赖（i18n、fluent、x25519 等用不上的），每周的 `cargo deny` 都要
  跟着它们。
- 考虑过自己定一个信封（PBKDF2 + 分块 AEAD，只用 `ring`）：依赖最少，但 PBKDF2 不抗 GPU，自定的格式也没有别的工具
  能解。

## 备份

入口 `MailClient::back_up(dest, BackupOptions)`，在引擎里跑（GUI，或 CLI 自己打开引擎）：每个数据目录一个引擎的规则不变，
GUI 开着时 `catmail backup` 和别的命令一样得到 `AlreadyRunning`。阻塞的工作只拿 `Storage`。

1. **库的快照**，在专门开的一个只读连接上：不占唯一的写连接（否则同步、发信都要等），也不占读池。临时文件在
   `<data>/backup.tmp/`（本地盘；目标可能是网盘同步的文件夹，SQLite 不该在那上面写），打开引擎时清掉遗留的。
   - 完整备份（`Store::snapshot_full`）：`VACUUM INTO ?1`，路径是绑定的参数，不拼进 SQL；目标文件先按 `0600`
     建成空的，SQLite 往空文件里写。一个读事务里的一致快照，顺便去掉空闲页；`user_version` 和 `auto_vacuum`
     跟着过去（后者必须是 `INCREMENTAL`，见[存储](storage.md#sqlite)，有测试），出来是一个文件、不带 WAL。WAL 下
     不挡写入，只是期间 WAL 不能回收，`journal_size_limit` 之后会截回去。拷贝要几秒，没有进度可报，但可以停：
     连接上挂一个 progress handler（rusqlite 的 `hooks` 特性），每一千条虚拟机指令问一次 `stop`。快照原样带走：
     游标、`pending_ops`、计数都不动，恢复的那一侧照["离线了一阵的设备"](#恢复出来的是一台离线了一阵的设备)处理。
   - 设置备份（`Store::snapshot_settings`）：新建一个最新 schema 的空库，在那个只读连接的一个事务里把要留的表
     逐行读出来写过去，再清游标、把 `drafts.reply_to_message_id` 置空，最后 `foreign_key_check`。没用 `ATTACH`：
     路径要转义进 SQL，而且源库得和目标在同一个可写连接上；逐行拷贝时源连接始终只读。`sqlite_sequence` 整表带上：
     恢复出来的库不会把旧库用过的 id 再发一遍（日志、agent 手里的 id 不会指到别的东西上）。**有测试枚举 schema
     里所有的表**，每张都必须归到"带"或"缓存"里，新迁移加的表不归类就失败（同 `blob_references` 的做法）；指向
     缓存表的列（`EMPTIED`）同样有测试。
2. **blob**：对快照（不是现在的库）求 `Db::blob_references`，库和 blob 才一致。逐个流进 tar，期间钉住
   `BlobStore`（`pinned`）：GC 这一轮什么都不删，不会把快照还引用着的 blob 删掉。钉住是一个计数，不是一直
   拿着 GC 那把锁的读锁：完整备份要几分钟，而等写锁的 GC 会把之后的读者（`put`、`refresh`，也就是存正文）
   一起挡住。GC 在写锁下删每个 blob 之前看计数，计数在读锁下加，所以一个 blob 要么在钉住之前删完，要么不删。
3. **密码**（设了口令时，紧跟在清单后面）、**配置文件**（调用方给出配置目录）。设了口令时整个 tar.gz 流经
   `age::Writer` 再落盘。
4. 写到目标旁边的临时文件，fsync 后 rename，不覆盖已有文件（[CLI 的约定](cli.md)），`0600`。`BackupOptions.replace`
   只给保存对话框选出来的文件用（对话框已经问过是否替换）：这时覆盖；目标旁边因为没有权限建不了临时文件（Flatpak 的文档 portal
   只给出那一个文件）就原地写：备份先完整写到数据目录里的临时文件（`backup.tmp/`，和快照在一起），写完、没被取消，
   才截空目标把它拷进去，所以写失败或被取消时已有的那份原样不动；代价是这期间多占一份备份的空间。只有最后那次
   拷贝失败才会毁掉原文件，这时把它删掉：留下半个会被当成备份。只认权限不足这一种：别的失败（磁盘满）直接报错。
   Flatpak 里实测文档 portal 允许在文档目录里建临时文件再改名，正常走不到原地写。
5. 库引用而磁盘上已经没有的 blob 跳过、记日志，清单里的 `counts.blobs` 是真正写进去的个数；恢复时这类 blob 计入
   `Restored::missing_blobs`。完整备份里缺的若是邮件的正文或附件，读到时照常重新下载（见[正文与附件](bodies.md)）。

### 进度与取消

完整备份写要几分钟，读也一样。谁发起谁拿着一个 `backup::Job`（`client/backup/job.rs`），`MailClient::back_up`
和恢复的各个入口（`MailClient::stage_restore`、`MailClientBuilder::restore` / `stage_restore`、`backup::check`）
各有一个参数收它（不在 `BackupOptions` 里：选项是可以复制、重用的数据，取消标志不是）：

- **进度**是字节数（`Progress { done, total }`）。备份：快照的大小加各个 blob 的大小，按读进 tar 的字节算
  （压缩之前，所以和文件大小无关）；快照做完之前没有总数，`Job::progress()` 是 `None`。恢复：备份文件的大小，
  按从文件读出的字节算（解密、解压之前）。读到头之后的校验（`integrity_check`、迁移）没有进度，条停在满格；校验可以取消（见下），迁移不行。
- 每读一块都计数，但只按总数的 1/200 一步对外公布（`tokio::sync::watch`）：跟着它的界面每公布一次重画一次。
  `Job::progress_after(seen)` 等到进度和上次看到的不一样，不需要 runtime，GUI 的任务和 CLI 都用它。
- **取消**是一个标志（`Job::cancel`）：读每一块之前看一次，快照和恢复时校验库（`Store::check`）的 progress
  handler 也看。停下来的备份、恢复以
  `Error::Cancelled` 失败，什么都不留：临时文件、`backup.tmp/` 里的快照、`restore/`、为恢复建的密钥环条目，都走
  失败时本来就有的清理。不管工作因为取消报了什么错，交回调用方的都是 `Cancelled`（`Job::outcome`）。
- **来不及的取消不算数**：备份在临时文件写完并 fsync 之后、改名（原地写是拷进目标）之前，恢复在写 `ready` 之前，
  最后看一次标志，之后就是成功。前端只看
  结果：成功了就照成功处理，哪怕用户刚按过取消。备份过了这一次（`Job::settle`）之后再失败，报的是真正的错，不再
  改写成 `Cancelled`：原地写的那次拷贝失败会毁掉原文件，不能悄悄过去。
- 设置备份也接着同一个 `Job`，只是一两秒就完，前端不为它显示什么。

## 恢复

分两步：**暂存**（解包、校验、迁移，随时可以失败，什么都没变）和**换入**（几次 rename，在锁下，下次打开时做）。

- GUI 开着引擎时不能换自己脚下的库。考虑过先关引擎、恢复、再重启：解包可能几分钟，期间每个视图拿到的都是
  `Error::Closed`；文件选错了、口令不对，也要到关掉引擎之后才知道，只能重启回来。暂存时引擎照常运行，失败了应用
  毫发无损。
- 换入是幂等的几步，中途崩溃由下次打开接着做完，不需要另外的日志。

**暂存**（`MailClient::stage_restore`，引擎运行中，同时只有一个，`Storage` 里一把锁；
`MailClientBuilder::restore`，没有引擎时自己拿数据目录的锁，暂存后立即换入，旧库打不开或 schema 比程序新也能做，
这时读不出旧库的键，密钥环里的旧条目留着不删；`MailClientBuilder::stage_restore` 是它的前一半，只暂存，给引擎
打不开的 GUI 用：换入留给重启后的那次打开，和引擎开着时一样会报 `MailClient::restored`。打开会消耗 builder，
所以 GUI 在打开之前先要一个同目录、同密钥环、不带锁的 `MailClientBuilder::restorer`）。`backup::check` 把文件暂存到一个临时目录再删掉：和恢复走同一条路，
什么都不改。`backup::inspect` 只读清单，给确认对话框用。`backup::is_encrypted` 看文件开头，前端据此先问口令，
`backup::unlock(file, 口令)` 试它：对了交出 `backup::Key`（不透明，里面是那个文件的文件密钥，用后清零），错了是
`Error::WrongPassphrase`。上面这几个入口（`inspect`、`check`、两个 `stage_restore`、`restore`）收的是
`Option<Key>` 而不是口令；加密的文件没给是 `Error::PassphraseNeeded`。scrypt（约一秒、256 MB）因此每试一次
口令跑一遍，恢复一次只有 `unlock` 那一遍，读清单和暂存都不再拉伸口令。考虑过让 `inspect` 顺带交出句柄：那样
`check` 和不看清单的调用方还得另有一条收口令的路，口令的入口就不止一个。确认之前留在内存里的是文件密钥而不是
口令：它只开这一份文件。

1. 顺序读文件到 `<data>/restore/`：解密和 gzip 的校验贯穿始终，任何一块不对就删掉 `restore/` 返回错误。
2. 清单：格式、schema 版本不比程序新。
3. 库：打开之前先读它的 `user_version`（`schema_version_of`，只读），必须等于清单里的 `schema` 且不是 0：
   `Store::open` 会把还不是库的文件（空文件）建成一个新库再迁移，校验自然通过，恢复出来的就是一个空的数据目录。
   然后 `Store::open` 打开暂存的库（迁移到最新），`integrity_check`、`foreign_key_check`，`auto_vacuum` 不是
   `INCREMENTAL` 就 `VACUUM` 换上；[扣下发件箱](#发件箱恢复后扣下)；把带来的密码写进密钥环的新键（先把新键的名单
   写到 `restore/made`）；[其余的键名只按本机的登录沿用](#凭据)，带来密码的行改成新键；关闭（不留 WAL）。
   这是在锁下打开一个暂存的文件，不是绕过 `MailClient` 打开数据目录的库。
4. blob 经 `BlobStore::put` 进 `restore/blobs/`，核对哈希。`put` 逐个 fsync 内容，但不同步它改名进去的目录：写
   `ready` 之前用 `BlobStore::sync_dirs` 把这些目录同步一遍，`ready` 才担保得起"文件都在"。`check` 的那份读完就删，
   用 `BlobStore::put_unsynced`，也不同步目录。逐个 fsync 在大邮箱上是恢复里最慢的一段（十万个 blob 在 ext4 上约
   50 秒，一次 `syncfs` 不到 1 秒），没有改：各系统要各走一条路，而恢复很少做（#492）。库引用而文件里没有的 blob 只计数、报告：缓存的会重新
   下载；草稿附件和发件箱快照由备份一侧保证带上。
5. 最后写 `restore/ready`（fsync）：内容是要从密钥环删掉的旧键。
6. 配置文件随暂存的结果（`StagedRestore`）在内存里交还调用方，由它用 `StagedRestore::write_config(dir)` 写回
   配置目录（逐个原子替换，备份里没有的文件不动）：引擎不认识配置目录。带哪些文件是 core 里的白名单
   （`backup::carries_config`：`settings.json`、`mcp-tokens.json`、`themes/*.json`），不是整个目录：macOS 上配置
   目录就是数据目录；写这些文件的 crate 各有一个测试断言自己的文件名在名单上。GUI 先停掉设置的写入
   （`SettingsFile::stop_saving`）再写回，随即重启。

条目名从不拼进路径：只认清单、库、白名单里的配置文件名和 `blobs/<sha256>`，别的一律跳过（更新的 catmail 可能加了
新条目）。以 `age-encryption.org/` 开头的文件是加密的备份，先过[加密](#加密)那一层。

**换入**（拿到数据目录的锁之后、`Store::open` 之前；每一步先看状态，可重入）：

1. 没有 `restore/ready`：`restore/` 是放弃了的暂存，删掉（连同 `restore/made` 里为它建的密钥环条目），照常打开。
2. 删掉 `catmail.db-wal`、`catmail.db-shm`，再删 `catmail.db`：旧库的 WAL 留在新库旁边会被当成新库的。
3. `restore/catmail.db` → `catmail.db`。
4. `blobs/` → `blobs.replaced/`，`restore/blobs/` → `blobs/`，再删 `blobs.replaced/`（遗留的由下次打开清）。
5. 删 `ready` 里列的密钥环条目，删 `restore/`。

之后照常打开：`handoff/` 本来就清空；恢复来的 blob mtime 是新的，GC 的宽限期重新算；远程图片缓存按 URL 存，不动。

**替换前不自动留底**（第一期）：换入之后旧数据就没有了，确认对话框写明会替换什么。数据目录里没有账户时（新机器）
没有什么可丢。自动留底和[自动备份](#分期)一起做：恢复前先自动备份一次，被换掉的密钥环条目也要留到那份备份轮替掉。

## 前端

**CLI**（照 [CLI](cli.md) 的约定：`--json`、退出码、不覆盖文件）：

```sh
catmail backup FILE [--full] [--passwords]   # --passwords 要口令：提示输入两遍，或 --passphrase-stdin
catmail restore FILE [--replace]             # 数据目录里已有账户时要 --replace（终端上则先问）
catmail restore --check FILE                 # 读完整个文件并校验，打印清单，什么都不改（不建数据目录和日志）
```

`--full` 带上本机保存的邮件。三个命令在 stderr 是终端时显示一行进度（`Backing up: 43% of 280.4 MB`，做完擦掉），
Ctrl-C（或 SIGTERM）取消：等引擎把临时文件收拾掉再退出，说明什么都没写、什么都没恢复。`restore` 和 `restore --check` 遇到加密的文件先要口令：终端上问一次，否则
`--passphrase-stdin`（读 stdin 的一行），当场 `backup::unlock`；口令不对直接失败，不重问。`FILE` 是目录时写成其中的 `catmail-<日期>-<时间>.catmailbackup`；配置目录取
`--config-dir` 或平台默认的那个，设置跟着备份、恢复。`restore` 在打开引擎之前处理：先 `inspect`（不是备份的文件在
提问之前就失败），已有账户、或旧库打不开时要 `--replace`（终端上先问），然后 `MailClientBuilder::restore`。
应用开着时两个命令都是 `AlreadyRunning`。

**GUI**：

- Settings › General 加一组：Back Up、Restore。
- 登录页（还没有账户）加 Restore from a Backup：换电脑的人从这里进。
- 备份：选项只有"包含已下载的邮件"和"包含密码"，然后是系统的保存对话框；完整备份显示进度、可以取消。
  点 Back up 先出一个对话框（`backup::options_dialog`）：两个开关，都默认关。"包含已下载的邮件"就是完整备份；
  "包含密码"打开后才出现口令的两个输入框（`backup::new_passphrase`：空的、两次不一样都留在对话框里说明），
  说明忘了口令找不回来。Continue 之后是保存对话框。每次都重新问，不记上次的选择：带不带邮件和密码是这一次
  备份的参数，不是窗口或设置的状态。
- 进度对话框（`backup::progress_dialog`，窗口的状态 `Following`）：只给要一阵子的备份
  （`catmail_frontend::settings::backup::takes_a_while`，也就是完整备份），写和读都用它。标题、一条进度条
  （`form::progress`，快照做完之前是空的）、Cancel；按了 Cancel 按钮变灰，等引擎那边真的停下对话框才关。
  取消不是错误：不提示，按钮恢复可用。设置备份一两秒就完，不出这个对话框。
- 恢复带邮件的备份时，确认之后同样出进度对话框。暂存是应用的任务，对话框是窗口的：窗口关了暂存照样做完。
- 恢复：系统的打开对话框 →（加密的问口令：单行的密码对话框，试一次约一秒（`backup::unlock`），错了留在对话框里
  再输，取消就什么都不做；试对了拿到的是 `backup::Key`，后面的暂存用它）→ 确认对话框列出备份的日期、里面的账户、会替换掉本机的什么、邮件是随备份来还是从服务器取回、密码是
  随备份来还是之后再问 →
  Restore and restart。重启（`shell::restart_restored`，退出原因 `QuitReason::Restore`）：引擎关掉之后由 nsh 的
  `desktop::restart()` 在本进程退出后用原来的参数再启动（macOS 的 `.app` 经 Launch Services）；Flatpak 里沙箱随
  进程结束，改由 portal 启动（和更新共用 `system::update::restart`）。和别的退出一样，有写信窗口关不掉时退出被
  取消，暂存留着，换入在下次启动时完成。
- 重启后的引擎知道自己刚换入了一份备份（`MailClient::restored`）：这次启动一定开窗口（哪怕原来是登录时在后台
  启动的），并提示一次"已从备份恢复"。
- 提问是窗口的事，回答之后的事是应用的（`shell::in_root`）：暂存、写回设置、重启不跟着问的那个窗口。窗口的任务
  随窗口结束，而引擎线程上的暂存照样做完；交给窗口的话，确认之后关掉主窗口（开着"关窗后继续运行"），应用就带着
  一份已经暂存的备份继续用旧库，之后写的草稿在下次启动时被换掉。
- 设置写回失败时用一个对话框说清楚（不是会消失的提示）：账户、规则、草稿随重启恢复，设置、主题、MCP 令牌没能
  全部写入（带原因），沿用现有的；只有一个 Restart 按钮，关掉对话框也一样重启。库这时已经暂存好，下次启动一定
  换入，留在原来的应用里做的任何事都留不下来，所以不给"稍后"。文案在
  `catmail_frontend::settings::backup::settings_not_restored`。
- 引擎打不开（库损坏、或是更新的 catmail 留下的）时，主窗口在原因下面多一段说明和 Restore from a backup：同一个
  流程，确认对话框按"会替换本机的一切"问（打不开的库也是用户的），暂存走 `MailClientBuilder::stage_restore`
  （`engine::restorer`），然后重启。设置对话框要引擎才开得了，所以入口放在这一页。另一个 catmail 正开着数据目录
  （`AlreadyRunning`）或目录属于别的用户（`DataDirNotOwned`）时不给：那不是这个应用该换掉的。
- 恢复之后不需要专门的界面：缺凭据的账户照现有的登录问题显示，扣下的邮件在发件箱里按 `unknown` 显示。
- 文案四种语言；Flatpak 下文件经 portal 的对话框选取，不需要新的权限。

## 代码在哪

- `catmail-types`：`backup.rs`，清单和恢复的结果，纯数据。
- `catmail-store`：`schema/backup.rs`，设置快照、`check`、`close`，和迁移放在一起（表的归类跟着 schema 走）。
- `catmail-core`：`client/backup/`（`mod.rs` 文件格式和白名单，`write.rs`，`restore.rs`，`age.rs` 口令加密，`job.rs` 进度与取消），公开路径是
  `catmail_core::backup`。放在 `client/` 下：调用它的只有 `MailClient` 和 `MailClientBuilder`，换入发生在引擎打开之前。
  不放进 `engine::storage`：那样 `storage` 成了目录模块，要把它二十来个函数的接口先收窄才不算浅模块，是另一件事。
- `catmail-frontend`：`settings/backup.rs`，文件名和确认对话框的文案。
- `catmail-gui`：`windows/backup.rs`。`catmail-cli`：`cmd/backup.rs`。

## 测试

- store：完整快照与原库一致（每张表的行数、游标、`user_version`、`auto_vacuum`，一个文件）、让它停就停；
  设置备份的表归类（枚举 schema）；游标清空；快照的 blob 引用；钉住期间 GC 不删也不等。
- core，假服务器上往返：账户、规则、草稿、排队中的邮件 → 备份 → 恢复到空目录（`MemorySecrets`）→ 都在；发件箱那条
  是 `unknown`，假 SMTP 没收到 DATA；完整备份恢复后同步追上（备份之后到的邮件出现，删掉的消失）；没有密码的账户报
  登录问题，`set_account_password` 之后恢复正常。
- 故障：换入的每一步之后中断再打开，都能做完；口令错、文件截断、blob 哈希不符、条目名带 `../`，数据目录原样不动；
  更新 schema 的备份被拒绝；`0001_init` 时期的备份能迁移上来。
- 加密（`age.rs` 的单元测试）：各种长度（空、不满一块、正好一块两块）往返；口令错；文件密钥只开它出自的那个
  文件，同一口令封的另一个不行；改一个字节、截断在块内和
  块边界、两块对调、末尾多一块、末尾补一个空块，都读不出来；头部的 work factor 过大、MAC 被改、给密钥加密的、
  更新的版本、各种不合格式的行；age 工具（`age -p`）写的一个样本文件能解开。
- 和 age 命令行互解（`tests/lifecycle/backup.rs`）：catmail 加密的 `age -d` 解开是那个 tar.gz，`age -e` 加密的
  catmail 能恢复。口令经 age 的 `batchpass` 插件给（没有终端）。age 来自 flake 的 `testenv` 环境，`run.sh` 打印
  `CATMAIL_TEST_AGE`；没有这个变量就跳过，Linux CI 上必须有。
- 带密码的往返：换机器恢复后不用输密码就能同步；本机恢复用的是备份里的密码，旧键删掉；暂存被替换、被放弃后
  密钥环里不留条目；不加密的文件里的 `secrets.json` 不认。
- 完整备份的往返：恢复到另一个目录后，不问服务器就有邮件列表、原文和没回放的改动；同步之后备份之后到的邮件
  出现、改动回放。进度走到头（备份是库加 blob 的字节数，恢复是文件大小）。
- 取消：停掉的备份（两种范围）、暂存、`check`、`restore` 都是 `Error::Cancelled`，数据目录、目标旁边、
  `backup.tmp/` 什么都没多；`job.rs` 的单元测试管计数、分步公布和"停了之后不再读"。
- GUI（headless）：登录页恢复的流程；带邮件的备份和恢复；备份进行中显示进度对话框、Cancel 之后什么都没写
  也不报错（Unix：目标是一个 FIFO，放在不能建文件的目录里，备份就停在开始写的地方等测试去读）。三个系统的
  CI 都跑。

## 分期

1. **重新输入密码**（独立的小功能）。已实现。
2. **设置备份与恢复**，不加密、不带密码：CLI、GUI、登录页入口。已实现。本机找回已经完整可用（密钥环还在）；
   换机器要逐个重输密码或重新登录，其余都回来。
   - 连带做了：CLI 在密码被拒或没有密码（`kind == Auth`）时提示该用的命令，像 `Reauthorize` 提示
     `account reauth` 那样（`output::login_hint`，在 `sync`、`watch`、`outbox`、`main` 四处）。恢复到新机器后
     每个密码账户都会撞上这个错误。提示分清三种情况：密码账户的登录是 `account password`，有自己登录的身份
     发信被拒是 `identity password`，OAuth 账户的 `Auth`（服务器不收 token）不提示。这套判断
     （`PasswordOf::of_account` / `of_identity` / `sending`）从 `catmail_frontend::login` 下移到了 `catmail-types`，
     GUI 和 CLI 共用，`MailClient::set_password(PasswordOf, …)` 按它分派。`main` 里不知道是哪个账户，只对
     `Error::NoPassword` 给两条命令的通用提示：`AuthFailed` 可能是 `account add` 刚输错的密码，提示会误导。
3. **口令加密，带密码。** 已实现：`BackupOptions::passphrase`、`catmail backup --passwords`、备份对话框里的"包含密码"；
   恢复的各个入口认加密的文件。
4. **完整备份**（`--full`、进度与取消）。已实现：`BackupOptions::scope`、`backup::Job`，CLI 的 `--full`、进度行和
   Ctrl-C，GUI 备份对话框里的"包含已下载的邮件"和进度对话框；恢复同样有进度、可以取消。
5. **自动备份**：每次迁移之前和定期（常驻的引擎里）在 `<data>/backups/` 留最近几份设置备份；恢复之前自动留底；
   可选一个用户指定的目录（Flatpak 要经 portal 持久授权）。

每一期都要改的文档：网站四种语言的[数据存放位置](../../website/src/content/docs/zh-cn/guides/data-locations.md)和新的"备份
与恢复"指南；第 3 期起隐私政策和 README 里"密码只存系统密钥环"的说法要加上"除非你把它们写进加密的备份"，英文版
为准。

## 决定

1. **范围**：先做设置备份，完整备份放到第 4 期。考虑过只做完整备份：实现最少，但文件动辄几个 GB，多数人要的
   只是配置。
2. **密码**：只在设了口令的备份里带，OAuth 的 token 永远不带。考虑过永远不带任何凭据：不需要加密，第 3 期整个
   省掉，但换机器时每个账户都要重输一次，而应用专用密码多半已经找不回来。
3. **加密格式**：自己实现 age 格式（`ring` + `scrypt`），没选的两种见[加密](#加密)。
4. **恢复前自动留底**放在第 5 期，和自动备份一起做：第 2 期的恢复是整体替换，界面上先说清楚。
