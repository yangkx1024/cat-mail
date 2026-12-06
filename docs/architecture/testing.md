# 测试

[← 架构](../architecture.md)

协议行为先对进程内的假服务器测试（三个平台都跑），再对真实的 Dovecot 与 mailpit 测试（Linux CI 的
测试 job 里与其余测试一起跑）。运行方式见 [README / 构建](../../README.md#构建)。

## 假服务器（`catmail-testkit`）

只作为 dev-dependency，以及 `catmail-core` 的 `test-support` feature（同样只有测试打开）。直接按字节写
响应，故障可以精确到线上格式。

- **IMAP**：进程内、可修改邮箱内容，明文 / TLS / STARTTLS。BODYSTRUCTURE 和各 section 由每封邮件的原文
  推导（mail-parser），测试邮件就是普通的 `.eml`。SELECT 可写，支持 `UID STORE` / `COPY` / `MOVE`
  （带 COPYUID）/ `EXPUNGE`。像真实服务器一样报告别的连接造成的变化：每条连接记住所选文件夹的样子，
  任何命令的答复里顺带报告新邮件（`* n EXISTS`），`UID FETCH` 只回这条连接已经被告知的邮件（和 Gmail
  一样，刚到、还没报告的 UID 什么也不回），IDLE 时（每 10 ms 看一次）报告 EXPUNGE、EXISTS 和
  flags 变化（`FETCH`）；所选文件夹的 UIDVALIDITY 改变后，IDLE 中或收到下一条命令时回 BYE 并断开，
  和 Dovecot 一样。`UID SEARCH` 认 `ALL`、`UID`、`HEADER`、`TEXT`、`BODY`、`FROM` / `TO` / `CC` /
  `SUBJECT`、`OR` 和 `CHARSET`，文字按不分大小写的子串匹配原文（`BODY` 只匹配头之后的部分；像没有全文搜索
  插件的 Dovecot，但不解码 MIME）。记录当前打开的连接数。可注入的故障：
  - 连接：拉邮件头时断线（第 n 次）或挂起，拉正文时断线、挂起或按闸门放行，关闭当前所有连接
    （IDLE 中的也立即断开），每次 IDLE 一开始就断开、立即用 OK 结束或发一行无法解析的数据，拒绝登录，
    连接一段时间没有命令就断开（`idle_timeout`，像网易那样，IDLE 中不算），NOOP 回 NO 或回 BYE 断开；
  - 响应：重复或倒序的 FETCH、不带 UID 的主动 FETCH、section 回 NIL、要正文的 UID FETCH 只回 OK（前 n 次）、比原文多一字节的 RFC822.SIZE、
    STARTTLS 之后的明文注入；
  - 能力与状态：没有 CONDSTORE，关掉 MOVE、UIDPLUS 和 IDLE，通告 `LITERAL+` 或 `LITERAL-`（Gmail 模式默认
    `LITERAL-`；不允许的 `{n+}` 回 BAD 并断开，记下要过 `+` 的 literal 数），UIDVALIDITY 改变，带 CHARSET 的 SEARCH 回
    `NO [BADCHARSET]`，带文字的 SEARCH 无视文字、返回全部；
  - 服务器软件：QQ 邮箱（问候语 `QQMail XMIMAP4Server ready`，带 `TEXT` 的 SEARCH 返回全部，SEARCH 里的字面量
    当成 `{n}` 本身来搜）、Coremail 的问候语 `Coremail System IMap Server Ready`；
  - 写操作：拒绝 APPEND（回 NO，或不要 literal 直接回 NO）、APPEND 存下后不答复就断开，拒绝修改、
    修改后不答复就断开（或只在 EXPUNGE 后断开），COPY 之前先往目标投递一封。
- **Gmail**（`ServerState::gmail`）：`X-GM-EXT-1`，按[验证结果](labels.md#验证结果)模拟。邮件在"所有邮件"、
  已删除、垃圾邮件三个位置里，各带 `X-GM-MSGID` / `X-GM-THRID` 和标签；INBOX 等标签邮箱在每条命令（和
  IDLE 的每次查看）之前按"所有邮件"里的标签重建，各有自己的 UID，邮件带着标签时 UID 不变。测试改
  "所有邮件"里的邮件（`set_labels` 像 flags 一样让 MODSEQ 变大），直接改标签邮箱的会被重建覆盖。客户端在
  标签邮箱里的命令作用于邮件本身：flags 是邮件的，`\Deleted` 立即去掉这个标签（在草稿里整封删除），
  MOVE 到"所有邮件"是去掉标签，在两个标签之间 MOVE 是换标签；位置之间 MOVE 时 `X-GM-MSGID` 不变，已删除
  去掉 `\Inbox`，垃圾邮件再去掉 `\Important`。FETCH 支持 `X-GM-*`，在标签邮箱里不列它自己的标签；
  `UID STORE ±X-GM-LABELS`、`UID SEARCH X-GM-MSGID` 和 `X-GM-RAW`（只认我们写出的那部分语法：词、短语、
  字段前缀和 `{}` 里的 OR）。测试用 `move_message` 扮演另一个客户端在位置之间
  移动邮件；从 `mailboxes` 里拿掉"所有邮件"就是在 Gmail 设置里把它从 IMAP 隐藏。
- 测试还可以直接在客户端的数据库里加触发器，让某条写入失败，模拟磁盘满（`tests/common` 的 `sql`）。
- **SMTP**：明文 / TLS / STARTTLS，AUTH PLAIN / LOGIN，记录投递的信封和正文（已去掉点填充）。故障：
  421 问候、拒绝登录、SIZE 上限、拒绝指定收件人（4xx / 5xx）、MAIL FROM 回 451 或断线、对结束标记回
  指定的错误码、**收下邮件后不答复就断开**、STARTTLS 之后的明文注入。
- **OAuth**：令牌端点（`FakeTokenEndpoint`）像授权页那样发 code，再按真实端点的检查（client、secret、
  redirect、PKCE）换令牌，可以像 Microsoft 那样每次刷新换一个 refresh token、扣住答复或返回指定错误；
  `approve_in_the_browser` 扮演用户在浏览器里同意、浏览器回到应用的监听地址。`FakeGraph` 答 Microsoft
  Graph 的地址查询。IMAP / SMTP 的 `xoauth2` 状态只认一个 access token。`catmail-core` 的
  `test_support::OAuthFakes` 把一个服务商的这一边搭好（端点、Graph，并把它们配进客户端的 builder），
  core、CLI 和桌面应用的登录测试共用。
- **钥匙串**：`test_support::TestSecrets` 把密钥放在内存里，能像等用户解锁的钥匙串那样扣住写入
  （`hold_writes`，`write_held` 等到有写入被扣住），记下写过几次，也能读回存了什么。只要一个存储、不看
  内容的测试用 `MemorySecrets`。
- 测试里的客户端用 `test_support::client_builder`（数据目录、当前运行时和密钥存储）来建。core 的集成测试在
  `tests/common` 里搭环境：`client` 在自己的数据目录上建一个没有账户的客户端，`env_added` 再起假服务器、
  加一个密码账户；`reopen` 关掉客户端、在同一数据目录上重开。

## 真实服务器

`testenv/dovecot/run.sh` 以当前用户在临时目录里启动 Dovecot 和 mailpit（来自 flake 的 `testenv`
开发环境，版本随 `flake.lock` 固定）。测试读 `run.sh` 打印的变量，没有就跳过，
`CATMAIL_TESTENV_REQUIRED=1` 时失败。它们是一个测试 crate（`tests/dovecot/`），IMAP 和 SMTP 各一个模块，共用
`testenv.rs`（建客户端和账户、在 Sent 里找邮件）。`testenv` 环境里还有 age 命令行，`run.sh` 一并打印它的路径
（`CATMAIL_TEST_AGE`）：加密的备份和它互相解一遍（`tests/lifecycle/backup.rs`，见[备份与恢复](backup.md#测试)），
同样是没有就跳过、`CATMAIL_TESTENV_REQUIRED=1` 时失败。

- **IMAP**（`crates/catmail-core/tests/dovecot/imap.rs`）：预置 `testenv/fixtures/` 里的邮件，包括中文
  文件夹、层级文件夹、各种编码、HTML 加内嵌图片与 RFC 2231 文件名；另投递一封超过 2 MiB 的邮件走按
  部分下载。保存到 Sent 时先把 Sent 的 `tmp/` 设为只读让第一次 APPEND 失败，第二次就会先按 Message-ID
  搜索，所以 APPEND 和 `SEARCH HEADER` 都在真实服务器上验证过（因此不能以 root 运行）。操作队列也走
  一遍：改 flags、MOVE（同步后不重复拉取）、永久删除，结果直接看 maildir 的文件名和内容。后台同步
  以单独的 `push` 用户登录，在它 IDLE 时直接往 maildir 投递，新邮件不经同步出现在本地（Dovecot 用
  inotify 发现，通常不到一秒）。草稿同步用单独的 `drafts` 用户（不影响对预置邮件的同步断言）：上传、
  修改后替换、删除，看 Drafts 的 maildir 里只有一份且带 `DS` 标记。后台预取正文用单独的 `prefetch` 用户：
  投递一封小邮件和一封大邮件，同步后等它们的正文出现，小的能按中文正文搜到，大的只取了正文、附件留在
  服务器上，两封都仍是未读。问服务器的搜索在预置用户的一个新文件夹里投递 UTF-8 和 GBK（base64）正文的
  中文邮件，确认没有全文搜索插件的 Dovecot 能按子串搜到两封，并搜过包括 UTF-7 名字在内的全部文件夹。
- **SMTP**（`tests/dovecot/submission.rs`）：Dovecot 的 submission 服务（STARTTLS 与隐式 TLS 各一个端口，
  `run.sh` 用 openssl 生成 127.0.0.1 的自签名证书，测试只信任它；`submission_max_mail_size` 为 1 MiB）
  转发给 mailpit，测试从 mailpit 的 HTTP API 读回：信封收件人（密送只在信封里）、原文与 Sent 里的副本
  逐字节一致（服务器只在前面加 trace 头）、收件人被拒（mailpit 只收 `@example.com`）、超过 SIZE、密码
  错误。mailpit 存信时会给只在信封里的收件人加一行 `Bcc:`，所以"邮件里没有 Bcc"看的是 Sent 的副本。
  每次运行的邮件按 Message-ID 或带时间戳的主题区分，可以对同一组服务器重复运行；它以单独的 `sender`
  用户登录，和 IMAP 的测试互不影响，可以同时跑。

## GUI

窗口里的决策逻辑都在 `catmail-frontend`，抽成纯函数做表驱动测试，不经过窗口，也不用编译 GTK、WebKit 和 nsh：
列表刷新后选中去哪、移走后等它离开（`list`）、哪个事件重读什么及节流（`refresh`）、写信窗口何时保存 / 发送 /
关闭（`composer::Lifecycle`）、对邮件的命令作用于哪些邮件（`commands`）、发件箱的选择（`outbox`）、主题的推导与
导入（`theme`）、读信区的正文页面（`html`：CSP 在正文之前、图片改写成读信区的 URL、纯文本转义、和注入脚本
之间的消息协议、页面的图片请求什么时候应答）、设置文件、单实例、托盘的角标等。`catmail-gui` 自己只测不经窗口的几处：页面
高度和深浅、主题到 nsh token 的映射、图标。

窗口本身由 `catmail-gui` 的 `src/tests/` 无头驱动（nsh-testing 的 `Headless`，真实的 nsh 引擎和布局，不画图），
连 testkit 的假 IMAP / SMTP 服务器，像用户那样按、打字、右键选菜单、回答对话框，再看窗口里显示什么、服务器
上变成了什么：

- **读信**：点开一封，读信区显示它、它变成已读（服务器上有 `\Seen`）；归档后打开下一封；删到废件箱，在
  废件箱里再删要先确认（取消不删）；点"Show remote images"从 testkit 的 `FakeHttp` 取到远程图片，按钮随最后
  一张消失。
- **写信**：写信窗口发出新邮件（SMTP 收到的主题、收件人、正文，Sent 里有副本）；回复（收件人、
  `In-Reply-To`）；关掉写信窗口留下草稿，从草稿再打开内容还在；退出时每个写信窗口都先存好。
- **设置**：外观；关窗后常驻、托盘再打开窗口，关掉"关窗后继续运行"再关窗就退出；没有账户时的
  登录页登录后同步出邮件。
- **文件夹**：从侧栏菜单新建、重命名、删除（确认），服务器上跟着变。

外壳照常运行：测试构建里 nsh-testing 的一个 `Headless` 跑应用的根（`shell/headless.rs` 的 `Desktop`），根开的主窗口和
每个写信窗口都在这一个引擎里（nsh-testing 无头的多窗口），测试按窗口内容的 `test_id`（主窗口 `main`、写信窗口
`composer-<草稿>`）限定选择器（`TestWindow::at`），用 `press_window_close`、`quit_request` 关窗、退出。工具包的主线程
是测试起的一个线程，自己跑一个循环（`async-task` 跑 future，`invoke` 的任务和定时器排队）。所以开写信窗口、关窗询问、
写信窗口存完再关、退出流程、常驻，都走真实的外壳代码。引擎、设置这些是进程级的（和应用里一样），这些测试一个
接一个跑（搭假服务器之前就拿到一把锁，`Turn`），每个开始时把外壳的状态复原。客户端和应用一样在后台同步、发信，
窗口里的改动自己到达服务器。nsh 接住任务和事件处理里的 panic，引擎照常运行，测试会看不出来：`Desktop` 记下
引擎线程（`nsh-engine`）在测试期间的 panic，结束时有就让测试失败（不算拆的时候窗口还在画、引擎已经关了的）。⚠️ nsh-testing 把窗口里的对话框排在宿主的视口里，所以测试的视口设成主窗口的大小。

选择器尽量用用户看得见的文字和无障碍标签：输入框都有名字（写信的 To / Cc / Bcc / Subject 和正文、登录表单的
字段、命名对话框用它的标题），这对读屏也是需要的；只有读信区（区分标题和列表行）用 `test_id`。

无头测试证明不了的：画出来的样子（颜色、间距、裁切、字体）、web view 里的正文（`Headless` 不跑网页，正文页面
在 `catmail-frontend` 的 `html` 里测）、真实的输入法和平台的窗口行为。这些改动仍靠手动检查，
`CATMAIL_GUI_*` 环境变量（见 [GUI](gui.md#调试用的环境变量)）方便截图。

## 覆盖不到的

进程在同步或发信中途被杀：同步用"断线后重新同步"近似（事务边界相同）；发信的重启恢复由单元测试直接
构造中断时的数据库状态。
