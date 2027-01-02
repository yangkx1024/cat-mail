# 测试

[← 架构](../architecture.md)

协议行为先对进程内的假服务器测试（三个平台都跑），再对真实的 Dovecot 与 mailpit 测试（Linux CI 的
测试 job 里与其余测试一起跑）。测试用 cargo-nextest 跑（`cargo nextest run --workspace`，配置在
`.config/nextest.toml`）：每个测试一个进程、几个同时跑；`cargo test --workspace` 跑的是同样的测试，慢几倍。运行方式见 [README / 构建](../../README.zh-CN.md#构建)。

## 假服务器（`catmail-testkit`）

只作为 dev-dependency，以及 `catmail-core` 的 `test-support` feature（同样只有测试打开）。直接按字节写
响应，故障可以精确到线上格式。

- **IMAP**：进程内、可修改邮箱内容，明文 / TLS / STARTTLS。BODYSTRUCTURE 和各 section 由每封邮件的原文
  推导（mail-parser），测试邮件就是普通的 `.eml`。Content-Type 和 Content-Disposition 的参数照邮件头里写的原样发出（encoded word、`filename*`、不是 UTF-8 的字节都不解码），由客户端自己读，Dovecot 也是这样。SELECT 可写，支持 `UID STORE` / `COPY` / `MOVE`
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
- 测试里的客户端用 `test_support::client_builder`（数据目录、当前运行时和密钥存储）来建。core 的集成测试是
  一个测试二进制（`tests/main.rs`，每个文件一个模块：每多一个二进制就要把整个引擎再链接一遍），在
  `tests/common` 里搭环境：`client` 在自己的数据目录上建一个没有账户的客户端，`env_added` 再起假服务器、
  加一个密码账户；`reopen` 关掉客户端、在同一数据目录上重开。

## 真实服务器

`testenv/dovecot/run.sh` 以当前用户在临时目录里启动 Dovecot 和 mailpit（来自 flake 的 `testenv`
开发环境，版本随 `flake.lock` 固定）。测试读 `run.sh` 打印的变量，没有就跳过，
`CATMAIL_TESTENV_REQUIRED=1` 时失败。它们在 core 集成测试的 `dovecot` 模块里（`tests/dovecot/`），IMAP 和 SMTP 各一个子模块，共用
`testenv.rs`（建客户端和账户、在 Sent 里找邮件）。`testenv` 环境里还有 age 命令行，`run.sh` 一并打印它的路径
（`CATMAIL_TEST_AGE`）：加密的备份和它互相解一遍（`tests/lifecycle/backup.rs`，见[备份与恢复](backup.md#测试)），
同样是没有就跳过、`CATMAIL_TESTENV_REQUIRED=1` 时失败。

- **IMAP**（`crates/catmail-core/tests/dovecot/imap.rs`）：
  - **预置邮件与大邮件**：导入 `testenv/fixtures/` 中的邮件（含中文文件夹、层级文件夹、多种字符编码、HTML 与内嵌图片、RFC 2231 文件名），另投递一封超过 2 MiB 的邮件以验证按部分下载。
  - **保存到 Sent 与查重重试**：测试先将 Sent 的 `tmp/` 目录设为只读，使第一次 APPEND 失败；第二次重试时会先按 Message-ID 搜索，从而在真实服务器上同时验证了 APPEND 与 `SEARCH HEADER`（因此该测试不能以 root 身份运行）。
  - **操作队列**：覆盖修改 flags、MOVE（同步后不重复拉取）与永久删除，并直接核对 maildir 中的文件名和内容。
  - **后台同步（IDLE 推送）**：使用独立的 `push` 用户登录；在其 IDLE 期间直接向 maildir 投递新邮件，验证不经轮询即可在本地出现（Dovecot 通过 inotify 感知变化，通常不到一秒）。
  - **草稿同步**：使用独立的 `drafts` 用户（避免干扰对预置邮件的同步断言），覆盖上传、修改替换与删除，检查 Drafts 的 maildir 中始终只保留一份且带有 `DS` 标记。
  - **后台预取**：使用独立的 `prefetch` 用户，投递一封小邮件和一封大邮件并等待后台预取完成；验证小邮件可按中文正文搜索、大邮件只取正文而附件仍留在服务器上，且两封邮件都保持未读状态。
  - **问服务器搜索**：在预置用户的新建文件夹中投递 UTF-8 与 GBK（base64 编码）正文的中文邮件，验证未安装全文搜索插件的 Dovecot 能够按子串搜到两封邮件，并确认搜索遍历了包含修改版 UTF-7 名称在内的所有文件夹。
- **SMTP**（`tests/dovecot/submission.rs`）：Dovecot 的 submission 服务（STARTTLS 与隐式 TLS 各一个端口，
  `run.sh` 用 openssl 生成 127.0.0.1 的自签名证书，测试只信任它；`submission_max_mail_size` 为 1 MiB）
  转发给 mailpit，测试从 mailpit 的 HTTP API 读回：信封收件人（密送只在信封里）、原文与 Sent 里的副本
  逐字节一致（服务器只在前面加 trace 头）、收件人被拒（mailpit 只收 `@example.com`）、超过 SIZE、密码
  错误。mailpit 存信时会给只在信封里的收件人加一行 `Bcc:`，所以"邮件里没有 Bcc"看的是 Sent 的副本。
  每次运行的邮件按 Message-ID 或带时间戳的主题区分，可以对同一组服务器重复运行；它以单独的 `sender`
  用户登录，和 IMAP 的测试互不影响，可以同时跑。

## GUI

窗口内的纯决策逻辑全部抽到 `catmail-frontend` 中做表驱动单元测试，不依赖窗口实例，也无需编译 GTK、WebKit 或 nsh：
- 列表与刷新：`list`（刷新后选中保持、移走后等待离开）、`refresh`（按事件重读对应模块及节流）。
- 写信与操作：`composer::Lifecycle`（何时保存、发送、关闭）、`commands`（命令作用于哪些邮件）、`outbox`（发件箱可用操作）。
- 界面与系统：`theme`（主题推导与导入）、`html`（读信区正文页面：CSP 置于正文前、图片改写成读信区 URL、纯文本转义、与注入脚本的消息协议、何时应答图片请求）、设置文件、单实例、托盘角标等。

`catmail-gui` 自身只对不经过窗口的部分做单元测试：页面高度与深浅主题判断、主题到 nsh token 的映射以及图标资源。

窗口本身由 `catmail-gui` 的 `src/tests/` 无头驱动（nsh-testing 的 `Headless`，真实的 nsh 引擎和布局，不画图），
连 testkit 的假 IMAP / SMTP 服务器，像用户那样按、打字、右键选菜单、回答对话框，再看窗口里显示什么、服务器
上变成了什么：

- **读信**：点开一封，读信区显示它、它变成已读（服务器上有 `\Seen`）；归档后打开下一封；删到废件箱，在
  废件箱里再删要先确认（取消不删）；点"Show remote images"从 testkit 的 `FakeHttp` 取到远程图片，按钮随最后
  一张消失；标为未读、加旗标和去掉旗标（服务器上跟着变）；列表按未读、已读、有旗标过滤；把附件存到文件。
- **写信**：写信窗口发出新邮件（SMTP 收到的主题、收件人、正文，Sent 里有副本）；回复、回复全部（收件人、
  `In-Reply-To`）；转发和作为附件转发；附上文件再发出；没有收件人时不发、给出提示；关掉写信窗口留下草稿，
  从草稿再打开内容还在；退出时每个写信窗口都先存好。
- **发件箱**：服务器收下邮件后没答复就断开的那一封显示"未确认"，不会自己重发，用户选"再发一次"（先确认）
  或"标为已发"（只存到 Sent）；被服务器拒绝的可以重试或退回草稿。
- **设置**：外观、字号快捷键；关窗后常驻、托盘再打开窗口，关掉"关窗后继续运行"再关窗就退出；没有账户时的
  登录页登录后同步出邮件；删除账户（先确认，服务器上不变；删掉最后一个回到登录页）；打开给 AI 代理的
  服务、添加和删除令牌（真的发 HTTP 请求看令牌有没有用）。
- **文件夹**：从侧栏菜单新建、重命名、删除（确认），服务器上跟着变。
- **Gmail**：邮件带着它的标签显示，从标签菜单加上、去掉一个，服务器上的标签跟着变。
- 另有规则、备份与恢复、服务器上的草稿、会话、窗格宽度、更新和登录的测试，见各自的文档。

外壳逻辑在测试中照常运行，机制如下：

- **多窗口无头宿主**：测试构建中由 nsh-testing 的 `Headless` 运行应用根（`shell/headless.rs` 的 `Desktop`），主窗口与每个写信窗口都在同一引擎下启动（nsh-testing 支持无头多窗口）。测试通过窗口内容的 `test_id`（主窗口 `main`、写信窗口 `composer-<草稿>`）配合 `TestWindow::at` 限定选择器，并用 `press_window_close` 与 `quit_request` 触发关窗与退出。
- **主线程模拟与串行执行**：测试单独启动一个线程运行主循环（用 `async-task` 调度 future，`invoke` 投递的任务和定时器按序排队），因此打开写信窗口、关窗确认、存完再关、退出流程和常驻行为都走真实外壳代码。由于引擎和设置与真实应用一样都是进程级全局状态，无头测试通过一把测试锁（`Turn`）在搭建假服务器前排队串行执行，并在每个测试开始时重置外壳状态。nextest 下每个测试一个进程，这把锁不用等；`cargo test` 下它们一个接一个跑，占了整个测试的大半时间。
- **后台工作与 panic 捕获**：客户端像正式运行时一样在后台同步和发信，界面操作引发的改动会自动回放到假服务器。由于 nsh 会捕获任务与事件回调中的 panic 而让引擎继续运行，测试可能察觉不到错误；为此 `Desktop` 会记录测试期间引擎线程（`nsh-engine`）发生的所有 panic，在测试结束时断言失败（忽略拆解阶段窗口仍在绘制而引擎已关闭的 panic）。nsh 对响应图的告警（如在 effect 里写 signal）只在调试构建里记一条日志，`Desktop` 同样收下 `nsh_core::reactive` 的告警，有一条测试就失败。
- **停住的时钟**：要等几秒才发生的事（提示过几秒自己消失）不真的等。`Desktop::start_on_held_clock` 让应用
  用一个不会自己走的时钟，测试用 `Headless::run_for` 把它往前拨；引擎自己的工作（同步、发信）仍按真实时间跑。
- **视口限制（⚠️）**：nsh-testing 会把窗口内对话框排在宿主的视口范围内，因此测试将宿主视口设为主窗口大小。

选择器尽量用用户看得见的文字和无障碍标签：输入框都有名字（写信的 To / Cc / Bcc / Subject 和正文、登录表单的
字段、命名对话框用它的标题），这对读屏也是需要的；只有读信区（区分标题和列表行）用 `test_id`。

无头测试证明不了的：画出来的样子（颜色、间距、裁切、字体）、web view 里的正文（`Headless` 不跑网页，正文页面
在 `catmail-frontend` 的 `html` 里测）、真实的输入法和平台的窗口行为。这些改动仍靠手动检查，
`CATMAIL_GUI_*` 环境变量（见 [GUI](gui.md#调试用的环境变量)）方便截图。

## 覆盖不到的

进程在同步或发信中途被杀：同步用"断线后重新同步"近似（事务边界相同）；发信的重启恢复由单元测试直接
构造中断时的数据库状态。
