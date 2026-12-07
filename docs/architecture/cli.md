# CLI

[← 架构](../architecture.md)

`catmail-cli` 依赖 `catmail-core`（和托管 MCP 的 `catmail-mcp`），借用 `#[tokio::main]` 的 runtime 打开
`MailClient`。除 `catmail watch` 和 `catmail serve` 外不开后台同步和后台发信：改动、草稿、发信都在命令里当场
做完，做不完的留在队列里。

## 代码结构

```
src/
  main.rs        clap 的顶层 `Cli` / `Command`，开日志文件（见[日志](logging.md)）、打开 MailClient，分发，按错误决定退出码
  cmd/           每组命令一个文件，各自带 clap 参数类型：account（`account/`，连同终端里的 OAuth 登录 `sign_in.rs`）、sync、search（ls / search）、
                 read（read / attachment）、ops（mark / mv / archive / rm / label / ops）、folder（新建、重命名、删除文件夹）、
                 compose（compose / reply / forward / draft）、identity（发信身份）、outbox（send / outbox）、watch、gc、
                 backup（backup / restore）、mcp（serve、mcp token）；
                 mod.rs 是它们共用的查找（账户、分页游标、文件夹名）
  output.rs      给人看的输出：写 stdout / stderr、转义陌生人给的文本、对齐的表格、各命令的表格和信件视图
  json.rs        给脚本的 `--json` 输出
  exit.rs        退出码
  files.rs       把附件写到磁盘
```

## `--json`

`--json` 的结构在 `json.rs` 里逐个写出，不直接序列化 `catmail-types`：types 里改个字段名、
加个内部字段都不应该悄悄改变脚本读到的东西，而结构改了 `json.rs` 必须跟着改（枚举是穷尽匹配，
types 加变体会编译失败）。

- 每次输出是一个 JSON 对象，带 `"schema_version": 1`。项目目前已正式发布（`0.1.0`–`0.1.3`），版本 1 的结构保持向后兼容：仅新增字段时保留版本号 1；删除字段、改名或改变现有字段含义时才将版本号加一。
- 只执行改动、没有实体对象需要交回的命令（`draft rm`、`account password`、`identity default` / `name` / `password` / `rm` / `saves-sent`、`mcp token rm`、`ops dismiss`）在 `--json` 模式下没有任何 stdout 输出，是否成功通过退出码判断。若命令修改了某个对象且手头持有新状态，则照常输出该对象（如 `draft edit`、`draft detach` 输出改后的草稿）。列表统一放在对象的一个键下（如 `{"messages": [...]}`），方便以后并列增加分页字段。
- 时间是 UTC 的 RFC 3339 字符串；标记是单词数组（`"flags": ["seen", "flagged"]`），状态和类别是
  小写单词；ID 是整数，引用别的对象用对象名作键（`"account": 1`、`"folder": 3`）。
- `catmail sync` 失败的账户也在输出里，带 `error: {kind, message}`，`ops flush` 等回放没做完的账户
  同样；`catmail read --save` 另有
  `saved`（实际写入的路径）；`catmail watch --json` 每行一个对象，用 `event` 区分类型。
- `json.rs` 的快照测试固定了邮件、草稿、outbox 条目、改动和事件的完整结构；它失败说明输出变了。

## Gmail 的标签

与 GUI 同一套规则（见[位置与标签 / 界面](labels.md#界面)），用户标签由 `Folder::is_user_label` 判断：

- `ls` 列文件夹时，账户有标签就多一列 KIND（`folder` / `label`）；在 IMAP 中隐藏的标签（`listed = 0`）不列，
  但仍能按名字 `ls`、`label`。"所有邮件"在 IMAP 中隐藏时，表格下面和 `sync` 的报告里说明怎样恢复。
- `ls` / `search` 的邮件表格，有邮件带用户标签时多一列 LABELS（`ls` 不列正在看的那个标签）；`read` 多一行
  `Labels:`。
- 改标签：`catmail label <ids> --add Work --remove INBOX`；已删除、垃圾邮件里的邮件 `--add INBOX` 是把它
  移到 INBOX。`mv --from <标签>` 是从哪个标签移走（缺省是邮件的位置）。
- `--json` 只增加字段：文件夹的 `kind`、`listed`，邮件的 `labels`（标签文件夹的 id，系统标签也在内），账户的
  `mode`（第一次同步之前为 `null`）、`gmail_server`、`all_mail_hidden`，`sync` 每个账户的 `all_mail_hidden`，身份的 `server_saves_sent`
  与 `server_saves_sent_auto`（是不是猜的）、`own_login`（有没有自己的 SMTP 密码，`identity password` 只认这种）。

## 文件夹

`catmail folder add <名字> [--parent <文件夹>]`、`folder rename <文件夹> <新名字>`、`folder rm <文件夹>`：当场在服务器上
做（不进队列），连不上就失败、退出码 1。文件夹按名字找（与 `ls` 相同）；Gmail 上是标签。`--json` 输出
`{"folder": …}`，结构同 `ls` 的文件夹，`rm` 的是删除前的样子。规则见[文件夹与标签的管理](folders.md)。

## 规则与屏蔽

相关命令：`catmail rules [list|add|edit|rm|mv|enable|disable|run|preview|drafts|apply|discard]`，以及 `catmail block <地址>`、`unblock <地址>`、`blocked`。详细设计见[规则与屏蔽](rules.md)。

- **创建与编辑**：规则的目标文件夹按名字查找；`add` 未指定 `--name` 时，自动由条件和动作拼出名称。`edit` 按 `add` 的选项整条重写规则，同时保留原来的排列位置、启停开关与命中次数。
- **预览（`preview`）**：默认会连带向服务器查询正文关键词；加上 `--local` 则仅查本地已有正文（此时若条件包含“不包含某词”，本地尚未下载正文的邮件不算匹配）。
- **审核 agent 草稿（`apply`）**：在 stderr 打印起草令牌、待修改的旧规则、条件、动作以及收件箱内的匹配数量，用户键入 `y` 后才生效（`--yes` 跳过确认）。生效时校验打出来的 revision，若确认期间规则已被 agent 修改，则返回 `Conflict`。
- **同步与立即回放**：会改动邮件的命令（`run` 以及带 `--apply-to-inbox` 的 `add` / `apply`）先同步收件箱再匹配（离线时直接失败，`apply --apply-to-inbox` 的草稿保持不动）。随后的操作队列回放总是包含规则所在账户，并把这次同步期间顺带做的回放并入结果统计；只要有命令被服务器拒绝，命令同样以失败退出。
- **`--json` 输出**：常规命令输出 `{"rule": …}`、`{"rules": […]}`、`{"blocked": […]}`；预览输出 `{"total", "messages"}`；`run` 输出 `{"messages", "accounts"}`（分别表示收件箱匹配封数，以及类似 `ops flush` 的按账户回放结果）；带 `--apply-to-inbox` 的 `add` / `apply` 输出 `{"rule", "applied": {"messages", "accounts"}}`。纯文本输出同样报告匹配的邮件封数（例如对已读邮件再“标为已读”也算在内），而非生成的 op 数量。

## `serve` 与 MCP 令牌

`catmail serve` 像 GUI 一样常驻：引擎用 `MailClientBuilder::resident()`（后台同步、预取正文、后台发信、GC，
比 `watch` 多了发信），同时在 `127.0.0.1` 上提供 MCP（`--port`，默认 8642），
直到 Ctrl-C 或 SIGTERM（systemd、launchd 停服务时发的），停下时等进行中的请求答完。设计见 [MCP](mcp.md)。

`catmail mcp token add <名字> [--tier read|organize|draft|send|send_unasked] [--account <地址>]… / list / rm <名字>` 管 agent 用的令牌。
`--tier` 缺省是 `read`（只读）；`--account` 可重复，把令牌限定在这些账户，缺省是所有账户（以后加的也算）。账户按地址
记，不检查它现在是否存在：`add` 不打开引擎。令牌在配置目录的文件里，不在数据库里，
所以这几个命令不打开引擎，`serve`（或 GUI）运行时照样能用，删掉的令牌立即失效。`add` 把令牌打到 stdout，
只这一次，再往 stderr 打出把服务加进 Claude Code、Codex 的命令（令牌已填好，地址是默认端口）；`--json` 是
`{"token": {name, tier, accounts, created_at, secret}}`（`accounts` 为 `null` 即所有账户），`list` 是
`{"tokens": [...]}`，不带 `secret`。

配置目录是 `--config-dir`（`CATMAIL_CONFIG_DIR`），缺省与 GUI 相同。

## 退出码

| 码 | 含义 |
|---|---|
| 0 | 完成 |
| 1 | 失败：服务器拒绝、找不到、输入有误、本地出错…… |
| 2 | 用法错误（clap） |
| 3 | 没做完，但什么也没丢、也没被拒绝：留在队列里，`catmail sync` / `ops flush` / `outbox flush` 再做 |
| 4 | 有邮件可能已送达、也可能没有（outbox 的 `unknown`），只有用户能判断 |
| 141 | 没失败，但读输出的一方先关了 stdout（`\| head`）；128 + SIGPIPE，与被这个信号杀掉的程序相同 |

命令以 `exit::Exit { outcome, message }` 错误表达 3 和 4，其他错误都是 1。一次命令有多种结果时取
最需要用户处理的：4 > 1 > 3，所以 3 只在"只是还没轮到"时出现，脚本可以放心地稍后重跑。

stdout 被关不是失败（crate 禁用 `unsafe`，不能恢复 SIGPIPE 的默认处理）：`output.rs` 的 `outln!` 等写到
broken pipe 时记下来，之后的输出丢掉，命令照常做完（信照发、草稿副本照删、账户照同步），`main` 再按
`exit::code` 退出——命令失败时取它的码，不让一个不再读的管道盖住"可能已送达"；没失败才是 141。不会自己结束的
`watch` 发现 stdout 关了就像 Ctrl-C 一样停下。stderr 写不进去（`2>&1 | head`）就丢掉那一行（`errln!`）。

- `mark` / `mv` / `archive` / `rm` / `label` / `ops flush`：连不上服务器或超出下载限额（`ReplayReport.error` 的
  `transient`，改动都还在队列里）是 3；登录被拒绝（或 OAuth 账户要重新登录）也留着改动，但重跑没用、要先改密码或 `account reauth`，所以是 1；服务器拒绝了改动或
  草稿是 1，断线之前拒绝的也是。
- `send` / `outbox retry` / `mark-sent` / `outbox flush`：`queued` / `sending` 是 3，`failed` 是 1，
  `unknown` 是 4；`accepted` / `unsaved`（已发出、只是没存进 Sent）算成功。连 SMTP 服务器失败时邮件都推迟、仍是
  `queued`，所以还看这次 flush 的 `FlushReport.errors`：经这台服务器发的信，问题不是暂时的（登录被拒绝、
  不支持 STARTTLS）时是 1；按身份判断，一个身份暂时连不上不会掩盖另一个要先改的。不读账户状态：那是全局的，可能是别的发送留下的。`outbox flush` 只看这次处理的条目：
  `unknown`、`unsaved` 和 `failed` 的等用户处理，不会被它重试，也就不影响它的退出码。
- `sync` 有账户失败是 1：同步本身没有要排队的东西。账户同步了、但服务器拒绝了什么也是 1，与 `ops flush`
  相同：回放的改动被拒绝、撤销了（文件夹的 `changes_refused`），草稿没能存进 Drafts（账户的
  `drafts_refused`），或某个文件夹失败（文件夹的 `error`：只有服务器拒绝才留在文件夹上，连不上是整个账户
  失败）。`mv` 等退出 3 后，脚本跑 `sync` 就能知道改动最后有没有做成。

## 添加账户与发件身份

- **账户**：`account add` 用 `add_account(.., Verify::Login)`（与 GUI 的添加账户对话框相同），IMAP 和 SMTP 都登录成功才写
  keyring 和账户行，拼错的密码不会留下任何东西；SMTP 失败的错误以 `"outgoing mail server (SMTP)"` 开头，分得清
  是哪一个。`--no-verify` 换成 `Verify::Skip`，用于离线时或脚本里的本地测试服务器；这时密码错误要到第一次
  `sync` 或发信才发现。`account list` 的 SMTP 列和 `--json` 的 `smtp` 是默认身份的服务器；AUTH 列和 `--json` 的
  `auth` 是登录方式（`password`、`microsoft`、`google`）。
- **重新输入密码**：`account password <账户> [--password-stdin] [--no-verify]` 给密码账户换上新密码
  （`set_account_password`，见[存储 / 凭据](storage.md#凭据)）：在服务商那里改了密码，或密钥环里的条目不在了。
  默认先用它登录 IMAP，被拒绝就不动原来的；`--no-verify` 直接存。OAuth 账户在问密码之前就报错，并指向
  `account reauth`。`identity password <id>` 对有自己登录的发件身份做同样的事（登录它的 SMTP）；随账户建出的
  身份用账户的登录，报错并指向账户该用的命令（密码账户是 `account password <id>`，OAuth 账户是
  `account reauth <id>`）。成功时 `--json` 下不输出。
- **OAuth 账户**：`account add --oauth microsoft|google [--email <地址>] [--no-verify]` 在浏览器里登录（见
  [OAuth 登录 / CLI](oauth.md#cli)），和密码、服务器参数、`--name` 互斥（服务器是服务商的预设，名字取服务商的，
  之后可用 `identity name` 改）。授权地址和提示都在 stderr，`--json` 的 stdout 照旧只有账户。
  `account reauth <账户>` 在服务商要求时重新登录（`kind` 为 `reauthorize` 的错误都会提示这条命令），成功时
  `--json` 下不输出。
- **发件身份**：`identity add` 给账户加一个发件身份（另一个地址，经它自己的 SMTP 服务器和登录发信，如 Resend），同样
  用 `add_identity(.., Verify::Login)` 先登录，`--no-verify` 跳过；`identity list`（默认的标 `*`、排在最前；
  `SAVES SENT` 列是服务器会不会自动存已发送，猜的标 `(auto)`）、`identity name <id> [<name>]`（改 From 里的名字，
  不给或空白只用地址）、`identity default`、`identity rm`（默认的不能删）、`identity saves-sent <id> yes|no|auto`
  （`auto` 放回去重新猜，见[发信 / 保存到 Sent](sending.md#保存到-sent)）。
- **草稿与 `--from`**：`compose`、`reply`、`forward`、`draft edit` 的 `--from` 按 id 或地址（`identity_by_address`，
  几个身份地址相同时取默认的或较早的）选身份；不给时新信用默认身份，`reply` 用原信寄给的那个地址。`draft edit` 在
  `draft_senders` 给的身份里找：地址先在草稿自己的账户里找，再依次找其他账户，选了别的账户的身份草稿就搬过去
  （回复不行，见[发信 / 发件身份](sending.md#发件身份)），之后两个账户都保存到服务器（旧账户删掉 Drafts 里的副本）。
- **回复与转发**：`reply`、`forward` 先读原信得知账户，把身份连同 `--body` 和 `forward` 的收件人一起交给 `reply` /
  `forward`，草稿一次建成，不再事后 `update_draft`。`--body` 是写在[引文](sending.md#引文)上面的那段；`draft edit --body`
  只换这段，`--no-quote` 去掉引文。`forward --as-attachment` 把原信整封作为 `.eml` 附件，不引用（见
  [发信 / 草稿](sending.md#草稿)）。`draft show` 显示发出时的纯文本（正文和引文），`--json` 里 `text` 和 `quote` 分开。

## 登录出错时的提示

`kind` 为 `reauthorize` 或 `auth` 的错误，只有用户重新给出登录才解决，所以错误下面多一行该用的命令
（`output::login_hint`，在 `sync`、`watch`、`outbox flush` 和 `main` 的顶层错误四处）。恢复备份到另一台机器之后
每个密码账户都会遇到（密钥环里没有密码，见[备份与恢复](backup.md#凭据)）。

- `reauthorize`：`catmail account reauth <id>`。
- `auth`，密码账户（同步，或用账户的登录发信）：`catmail account password <id>`。
- `auth`，用有自己登录的发件身份发信：`catmail identity password <id>`。
- `auth`，OAuth 账户（服务器不收 token）：不提示，那不是重新登录能解决的。
- 是谁的密码由 `catmail_types::PasswordOf` 判断（`of_account`、`sending`），和 GUI 侧栏的 Enter password 同一套。
- 顶层错误不知道是哪个账户：只对 `Error::NoPassword` 给两条命令的通用提示。`AuthFailed` 不提示：它也可能是
  `account add` 刚输错的密码。

## 备份与恢复

提供 `catmail backup FILE [--full] [--passwords]`、`catmail restore FILE [--replace]` 与 `catmail restore --check FILE`，容器格式、加密与恢复机制见[备份与恢复](backup.md)。

- **备份（`backup`）**：在引擎内执行（`MailClient::back_up`），遵循[写文件](#写文件)的约定不覆盖已有文件；若 `FILE` 是目录，则在其中生成 `catmail-<日期>-<时间>.catmailbackup`。配置目录（`--config-dir` 或平台默认路径）里的设置、主题与 MCP 令牌一并打包。带上 `--full` 时包含本地已下载的邮件（`BackupScope::Full`），体积接近整个数据目录，输出会如实注明是否包含邮件。
- **进度与中断**：由于完整备份和恢复可能耗时数分钟，当 stderr 是终端时，会在同一行刷新进度（`Backing up: 43% of 280.4 MB`，`\r` 重画并在结束后擦除；不影响 `--json` 的 stdout）。收到 Ctrl-C 或 SIGTERM 时调用 `backup::Job::cancel`，等引擎安全停下并清理临时文件后以“interrupted”失败退出，不会留下半成品或改动任何数据（见 `cmd/backup.rs` 的 `followed`）。
- **恢复与校验（`restore` / `--check`）**：`restore` 会替换引擎要打开的数据库和文件，因此在 `main` 打开引擎前处理。程序先读清单：若数据目录中已有账户或现有库无法打开，非交互模式需传入 `--replace`，终端交互模式则先列出本机现有数据与备份内容让用户确认，随后交由 `MailClientBuilder::restore` 暂存并换入，并将配置写回配置目录（数据库损坏或 schema 比当前程序新时同样可恢复）。`restore --check` 会完整读完并校验整个备份文件（与恢复走同一条暂存路径，写到临时目录后清理），且先于数据目录和日志文件创建步骤执行，在全新机器上校验完不会留下数据目录。
- **口令与密码**：`backup --passwords` 将密码写进备份并用口令加密整份文件；在终端里要求输入两遍口令（不一致则失败），非终端通过 `--passphrase-stdin` 读取一行（与 `--password-stdin` 一样去掉行尾换行），拒绝空口令。`restore` 与 `restore --check` 遇到加密备份（`backup::is_encrypted`）时，会在读取清单前先索要口令（终端问一次，否则走 `--passphrase-stdin`）；口令错误（`Error::WrongPassphrase`）直接失败，不进行后续询问或改动。由于 `--passphrase-stdin` 占用了标准输入，此时替换已有账户必须显式传入 `--replace`。
- **输出与 `--json`**：纯文本输出会说明扣下了几封待发邮件、备份中缺失几个文件以及导入了几条密码。`--json` 结构如下：
  - `backup`：`{"file", "backup"}`；
  - `restore` 与 `restore --check`：`{"backup", "withheld", "missing_files", "passwords", "settings_restored"}`。
  - 其中 `backup` 为清单摘要：账户只列邮箱地址和登录方式；`scope` 为 `settings` 或 `full`；`messages` 为备份内的邮件封数；`passwords` 表示文件里是否实际携带了密码（即使加了密，若账户全是 OAuth 或密钥环里本就没有密码，该字段与文本输出仍如实记为 `false`）。

## 写文件

两个命令都不覆盖已有文件：路径是用户给的，但内容来自陌生人，误覆盖不可挽回。`read --save DIR`
遇到重名时加编号（`a (1).pdf`）；`attachment --output PATH` 指定了确切的名字，已存在（包括符号链接，
`create_new` 不跟随）就报错，要覆盖可以写到 stdout 再重定向。
