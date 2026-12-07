# catmail 架构

跨平台邮件客户端（Linux、macOS、Windows）。核心是一个与 UI 无关的邮件引擎，对外只暴露
`MailClient` 门面；CLI 与 GUI 是平级的两个前端。

本文只讲整体结构和贯穿各子系统的设计决定，实现细节见[子系统文档](#子系统)。项目简介见 [README](../README.md)（[中文](../README.zh-CN.md)）。

## 分层

| 层 | crate | 内容 |
|---|---|---|
| Frontends | `catmail-cli`、`catmail-gui` | 命令行（clap）；图形界面（Native Shell：Linux 用 GTK 4 与 WebKitGTK，macOS 用 AppKit 与 WKWebView，Windows 用 Win32 与 WebView2） |
| MCP | `catmail-mcp` | 给 AI agent 的工具、令牌与本机的 Streamable HTTP 服务（rmcp、hyper），由持有引擎的前端托管：`catmail serve` 和 GUI（见 [MCP](architecture/mcp.md)） |
| Desktop 逻辑 | `catmail-frontend` | 桌面前端里不依赖 UI 库的部分：配置与主题、视图模型与消息操作（侧栏、列表、读信、写信、规则、发件箱、登录表单、显示格式）、事件驱动刷新规则，以及系统集成（单实例、托盘与未读角标、通知文案、关窗常驻、开机启动、GUI 托管的 MCP 服务线程） |
| Facade | `catmail-core` | `MailClient`：async 方法 + 事件订阅，前端唯一依赖 |
| Services / Engine | `catmail-core` | 同步、后台同步（IDLE）、操作队列回放、按需下载与后台预取正文、Outbox；每账户状态；运行时桥接；凭据 |
| Storage | `catmail-store` | SQLite schema 与迁移、事务化 Repository、FTS5、内容寻址 `BlobStore`；全部同步 API |
| Protocol | `catmail-proto` | IMAP（自己的命令编码与连接驱动，imap-proto 解析响应）、SMTP（自己实现）、MIME 解析（mail-parser）与构建（mail-builder）、远程图片的 HTTP 下载、OAuth 的 token 端点与读 Microsoft 账户地址的 Graph（reqwest） |
| HTML | `catmail-html` | 邮件 HTML 的清洗（ammonia，样式表逐记号重写），以及读信区在清洗结果上做的几遍：图片、内嵌图片、深色时的颜色转换，和转成读信区显示的文字（html2text）；纯函数，无 IO |
| Domain | `catmail-types` | `Account`、`Folder`、`MessageSummary`、`Flags`、`Event`、ID 类型；纯数据，无 IO |

依赖方向：

```text
          catmail-cli ──────────┐
                                ▼
catmail-gui ─▶ catmail-frontend ─▶ catmail-mcp
     │                │                 │
     └────────────────┴─────────────────┴─▶ catmail-core
                                              ├──▶ catmail-store ─▶ catmail-types
                                              ├──▶ catmail-proto ─▶ catmail-types, catmail-html
                                              └──▶ catmail-html
```

`store` 与 `proto` 并列、互不依赖；前端不直接依赖 `store` / `proto`，需要的类型由 `catmail-core` 重新导出；`catmail-testkit`（假 IMAP / SMTP 服务器、假 OAuth token 端点）仅作为 dev-dependency。

桌面前端里不依赖 UI 库的逻辑放进 `catmail-frontend`，`catmail-gui` 只保留视图和外壳（窗口、主循环、退出）：模型测试无需编译 GTK、WebKit 和 nsh，增量构建快；crate 边界也让 UI 库类型进不了模型；更换 UI 库或新增前端时模型可复用（GUI 就从 GPUI 换到 Native Shell 过一次，见 [GUI](architecture/gui.md#选型)）。

## 关键设计

### 每个数据目录一个引擎

`MailClient::open` 对 `<data>/lock` 加独占文件锁并持有到引擎关闭，已被占用时返回
`Error::AlreadyRunning`。前端也可以先自己建目录并加锁（先调用 `Config::prepare_data_dir`，再调用 `Config::lock`），然后把锁交给引擎
（`MailClient::builder_locked`）。`Config::lock` 只负责打开锁文件并尝试加锁，因此重复重试时不会反复创建目录或打印警告；GUI 借此能在打开引擎之前先判断自己是不是该数据目录的实例（见[后台运行](architecture/background.md#单实例与唤起)）。同一个数据目录只有一个引擎在同步、发信、发事件，因此不需要跨进程的
任务领取、租约或变更通知。

代价是 GUI 运行时 CLI 不能打开同一个数据目录。以后让其他前端通过 IPC 连接正在运行的引擎，
而不是各自打开数据库。

### 运行时桥接

GUI 的主循环（GTK 的 GLib 循环、AppKit 的）和 nsh 每个窗口的视图线程都不是 tokio；IMAP / SMTP 栈却依赖
tokio reactor。`MailClient` 持有
（GUI：`MailClient::builder(cfg).open_async()` 自建）或借用（CLI：`.runtime(Handle::current())`）
一个 tokio runtime，每个公开方法把工作 `spawn` / `spawn_blocking` 到该 runtime 上再 await
`JoinHandle`，返回的 future 因此可以被任意 executor poll（`catmail-core/src/engine/runtime.rs`）。

- `Runtime` 与 `Engine` 分放在两个 `Arc` 里，后台任务只持有 `Engine`，不会在 runtime 自己的
  线程上 drop 最后一个 runtime 引用。
- `MailClient` 的各个克隆共享一份引擎，全部 drop 时关闭。如果前端无法保证退出前释放所有句柄（例如 GUI 退出时，句柄可能还留在视图、窗口状态或等待结果的任务里），可以调用 `MailClient::shut_down` 主动关闭：之后各克隆的调用和进行中的调用都会返回 `Error::Closed`，自建 runtime 随即执行 `shutdown_background()`。`shut_down` 会从槽中取出引擎引用并交给独立线程 drop，这样当最后一个引用释放时，可能触发 WAL checkpoint 的数据库关闭操作不会阻塞 UI 线程。
- 自建 runtime drop 时 `shutdown_background()`，不等待任务：状态都已落 SQLite。借用的 runtime 不会
  被关掉，所以只持 `Weak<Engine>` 的后台任务（发信、GC）还 select 引擎的关闭信号（`Engine::closing`，
  随引擎 drop），客户端一没就结束，不等下一次定时器；每账户的后台同步靠账户的取消信号，同样随引擎 drop。
- blocking 线程上的工作只拿 `Storage`（`storage.rs`：数据库、blob、远程图片缓存、钥匙串），不拿整个引擎。
  数据目录的锁也在 `Storage` 里，随最后一个句柄放开：引擎 drop 后还在写数据目录的工作写完才放。
  `MailClient::closed` 等的是这一刻，之后另一个引擎才能打开这个目录。
- `open` 在调用线程上加锁、迁移数据库、恢复中断的发送；有 UI 线程的前端用 `open_async`，把这些放到
  runtime 的 blocking pool 上，返回的 future 同样可以被任意 executor poll。
- 后台任务 panic 转成 `Error::Task`，GUI 进程不跟着崩。

### 错误

`catmail_core::Error` 是前端看到的唯一错误类型。用户能处理的失败有自己的变体（`AuthFailed`、
`OverLimit`、`Unsupported`、`AlreadyExists`、`OutOfSync`、各种 `*NotFound` 等），从下层错误里提升上来；其余的
store / IMAP / SMTP 错误包在不透明的 `StoreError` / `ImapError` / `SmtpError` 里，下层的错误枚举
不属于公开 API。

- 前端按 `Error::kind()`（`ErrorKind`：`Network`、`Auth`、`Reauthorize`、`OverLimit`、`Refused`、`OutOfSync`、
  `NotFound`、`Invalid`、`Conflict`、`Internal`）决定图标和动作，不去解析 `Display` 文本。`is_transient()`：
  什么都不改、稍后重试可能成功（网络、SMTP 4xx、超出下载限额）；`is_refusal()`：命令失败但连接仍可用，同一连接上
  其余的工作照常继续（引擎内部"记日志、跳过这个文件夹"的判断）。
- 后台工作的错误以 `ReportedError { kind, message, transient }` 交给前端：`ServerProblem.error`
  （账户状态）、`FolderSyncReport.error` 和 `ReplayReport.error`。登录被拒绝就是 `kind == Auth`；OAuth 账户的
  登录失效、要用户重新登录是 `kind == Reauthorize`（`ServerProblem::needs_sign_in`，见
  [OAuth 登录](architecture/oauth.md#登录被拒与重新授权)），两者都算 `login_rejected()`，没有单独的布尔位；`transient` 是 `is_transient()` 的结果，因为单看种类分不出 SMTP 的 421 和 554。
- **超出服务器的下载限额**（`OverLimit`）：服务器通常没有专用响应码，只能按错误文本识别（详见[正文 / 后台预取](architecture/bodies.md#后台预取)与[同步 / 后台同步](architecture/sync.md#后台同步与-idle)）。在将 IMAP 错误提升为 core 错误时最先匹配它，避免误判为需要改密码的 `AuthFailed` 或普通的 `Refused`。由于同一连接后续命令也会失败，引擎把它视为致命连接错误并立即停下本次同步；操作回放也不会将其记为永久拒绝而撤销用户改动，而是留在队列中等待限额解除。
- `ErrorKind` 故意不加 `#[non_exhaustive]`：以后加种类时，前端的 `match` 会编译失败，提醒每处都处理。

### 规则在引擎，措辞在前端

前端常需要提前判断引擎会如何处理（例如按钮是否可用、操作前要不要确认）。这些规则统一由 `types` 和 `core` 给出，前端不自行推导，以免规则变动后出现偏差（将来增加 IPC 前端时也不用重复实现）：

- **文件夹与操作规则**：由共享函数根据账户文件夹列表统一判定（store 内部也调用同一套逻辑，规则只写一处）：给定角色应选哪个特殊文件夹（`special_folder`）、删除是移入废纸篓还是永久删除（`DeleteOutcome`），以及移动或归档应改变位置还是增删标签（`MovePlan`）。
- **发件箱状态规则**：由 `OutboxStatus` 统一判断条目是否已发出、是否需要用户介入，以及当前能否重试、标为已发或取消（包括重试是否可能重复发信）；store 的状态转换也依据同一套判断。
- **展示文本与角色语义**：文件夹角色的显示名称及是否计入未读数由 `FolderRole` 决定；大小、日期、联系人与空主题等通用文本统一由 `catmail_core::display` 格式化。

措辞、图标、布局留在各前端。

### 事务与事件

数据库访问只经过 `Store::read` / `Store::write`：闭包里的各个 repository 共用同一个事务；
`write` 是唯一写连接上的 `IMMEDIATE` 事务，闭包返回 `Ok` 才提交；`read` 在只读连接池上读最后一次
提交的快照，不等进行中的写（见[存储](architecture/storage.md#sqlite)）。必须原子的东西（本地改动与它的
`pending_ops` 行、同步来的邮件与文件夹游标）放在同一个闭包里。

事件（`tokio::sync::broadcast<Event>`）的规则：

1. **先提交，再发事件**，绝不在 `write` 闭包内发，否则订阅者可能读到尚未提交的状态。
2. 由执行变更的后台任务发出，调用方中途 drop future 也不会丢事件。
3. 只携带 ID（"某账户的某文件夹变了"），前端收到后重新查询；`RecvError::Lagged` 时整体刷新，
   不会丢状态。

### 一行是服务器上的一封邮件，UID 绑定 UIDVALIDITY

`messages` 的一行是服务器上的一封邮件，与服务器的语义一致：flags、keywords、MODSEQ 都是这一行
自己的状态。普通 IMAP 账户上它就是一个（文件夹, UID）对，同一封信复制到 Inbox 和 Archive 是两封
邮件、两行，一封已读、一封未读都可以；不按 Message-ID 合并（它不可靠），相同的原文由内容寻址的
BlobStore 自然只存一份。

Gmail 的文件夹是标签，同一封邮件会出现在多个邮箱里。catmail 按 `X-GM-MSGID` 一封一行建模：邮件有唯一的位置（“所有邮件”、已删除或垃圾邮件里的 UID），其余邮箱是它的标签。普通账户是没有标签的特例，两者共用同一套模型，见[位置与标签](architecture/labels.md)。

UID 只在一个 UIDVALIDITY 内有意义。凡是持久化的、指向远端 UID 的东西（操作队列、草稿的远端
副本）都同时记下文件夹和它的 UIDVALIDITY，使用前核对。UIDVALIDITY 变化时这个文件夹的旧代际
整体作废：本地邮件删除重拉，指向它的操作标为冲突，绝不在新代际里按旧 UID 操作。

### 读不改服务器，改动走操作队列

同步和下载正文只用 EXAMINE 与 `BODY.PEEK`，不会把邮件标为已读，也不改服务器上的任何状态。
改动服务器的只有两条路：

- 用户对邮件的操作（标记、移动、删除）：在同一个事务里修改本地数据并写入 `pending_ops`，
  之后在 SELECT 下核对 UIDVALIDITY 再回放。离线照常可用，服务器拒绝时撤销本地改动。
- 用 APPEND 写入新邮件：发信后保存到 Sent；草稿每次修改后上传到 Drafts，它替换掉的旧副本经
  操作队列删除。APPEND 的答复可能丢失，所以每次 APPEND 都能事后按 Message-ID 查到，重试不会
  多出一份。

### 发信绝不在背后重复

发信先把草稿冻结成 outbox 里的一份 MIME 快照，之后每次尝试都发同一份字节。SMTP 发出结束标记
`.` 之前，先用 `write_durable` 提交 `unknown` 状态：在那之前的失败都能安全重试（服务器会丢弃
没结束的事务），从那之后不论断线、超时还是进程被杀都不自动重发，只由用户决定。保存到 Sent
失败只重试 APPEND，不会重发邮件。

### 每账户状态

引擎为每个账户保留一份 `AccountState`：同步锁（同步、操作回放与后台同步的每一步串行；完整同步按文件夹拿锁，等着的同步在文件夹之间插进来）、发送锁
（同一条 outbox 不会被同时处理）、按需下载用的小连接池、唤醒后台同步的信号、"已删除"标记，以及
最近几次连接服务器的结果（`MailClient::account_status`：同步、发信各自是否连续失败、是否登录被拒绝，
变化时发 `AccountStatusChanged`）。引擎只在实际对账户执行操作时才创建 `AccountState`：前端调用
`account_status` 查询不存在的账户 ID 时不会留下记录；同样，未开启后台同步（无需延迟上传草稿）时也不会记录草稿编辑时间。
连接和登录失败归在账户名下，不算在单封信或单次操作头上。删除账户时先置标记、清空连接池，进行中
的同步和下载立即返回 `Error::Cancelled`，不用等网络超时，然后才删除数据；这份状态作为墓碑
保留（账户 id 不复用），之后对它的任何操作立即取消。

开启后台同步（GUI、`catmail watch`）时，每个账户还有一个后台任务和它自己的一条连接：定时同步全部
文件夹，其间在 INBOX 上 IDLE（服务器不支持时轮询），本地改动入队后立即回放（见
[同步 / 后台同步](architecture/sync.md#后台同步与-idle)）。它与手动操作共用上面这些锁，而不是做成独占
全部连接、经 mpsc 接收命令的 actor：门面的方法已经按锁串行，按需下载有连接池，都经一个 actor 转发
不增加任何保证，反而让打开邮件排在同步后面。

`catmail-core` 内部按三层组织，依赖严格向下：

1. **底层基础设施与状态**（`engine/`）：与具体业务流程解耦的组件（配置、存储、凭据、连接池、事件广播、运行时桥接与账户状态等）。
2. **核心聚合层**（`Engine`，`engine/mod.rs`）：持有并管理上述资源与每账户状态，字段不对外暴露。
3. **上层业务与门面**：各领域工作模块（`sync/`、`body/`、`drafts/`、`send`、`search`、`accounts`）通过 `&Arc<Engine>` 协作，最外层由 `MailClient`（`client/`）暴露统一异步接口。

底层模块禁止反向引入 `Engine`，工作模块之间也只向下依赖，避免出现模块环状依赖（CI 会通过 `scripts/deslop.sh` 检查）。

### 安全边界

- **凭据**：密码只在系统密钥环里，不进 SQLite（账户的和各发件身份的）。添加先写密钥再插入行；删除先删行
  （`RETURNING secret_key`）再删密钥，并发删除不会留下孤立凭据。
- **TLS**：rustls + 操作系统的信任库；配置了 STARTTLS 就必须成功，绝不降级为明文。
- **邮件内容不可信**：HTML 入库前经 ammonia 清洗，样式表由 cssparser 逐条重写（不能取资源、
  不能结束 `<style>`）；远程图片默认不加载，GUI 读信不发出任何网络
  请求，除非用户对这封信点了"Show remote images"，下载也由引擎做（`MailClient::fetch_remote_images`：
  不带 cookie 和 referrer，只 GET）；正文所在的 WebView 有自己的网络，所以页面关掉脚本，并由 CSP 只放行
  `data:` 图片、读信区自己的 scheme 和内联样式，要显示的图片都由读信区应答（见 [GUI / 读信](architecture/gui.md#读信)）；服务器给的值（BODYSTRUCTURE、msg-id）写进邮件头之前都要校验。
- **本地数据**：数据目录只有本用户可访问，交给其他程序的文件也放在里面。

## 子系统

| 文档 | 内容 |
|---|---|
| [同步](architecture/sync.md) | 文件夹对账、UIDVALIDITY、增量拉取、游标与断点续传、容错、邮件头 |
| [操作队列](architecture/op-queue.md) | 标记 / 移动 / 删除的本地效果、回放顺序、拒绝时的撤销、无 MOVE 服务器上的 COPY |
| [正文与附件](architecture/bodies.md) | 按需下载的两条路径、后台预取与每日预算、正文提取、HTML 清洗、内嵌图片 |
| [草稿与发信](architecture/sending.md) | 草稿与回复、草稿同步到服务器、outbox 状态机、SMTP 客户端、重试、保存到 Sent |
| [文件夹与标签的管理](architecture/folders.md) | 新建、重命名、删除文件夹和 Gmail 标签：当场在服务器上做而不进队列、能改哪些、答复丢失后的重来 |
| [位置与标签](architecture/labels.md) | Gmail 按标签建模：一封邮件一行、位置与标签、同步、操作与界面 |
| [规则与屏蔽](architecture/rules.md) | 本地规则在存下新邮件的事务里执行、到达邮件先取正文再匹配字词、全局屏蔽、应用到已有邮件、agent 起草而用户 Apply |
| [IMAP / SMTP 连接](architecture/protocol.md) | IMAP 库（改用 imap-proto 的决定）、连接层的严格解析、连接池、认证、TLS |
| [OAuth 登录](architecture/oauth.md) | Microsoft 与 Google 账户的 XOAUTH2、应用注册与审核、浏览器授权与本机回调、token 的存放与刷新、重新授权、发件地址、登录页与 CLI |
| [存储](architecture/storage.md) | SQLite 约定、计数、跨账户约束、全文搜索、BlobStore 与 GC、凭据 |
| [备份与恢复](architecture/backup.md) | 设置备份与完整备份（可选口令加密带密码）、重新输入密码、恢复校验与暂存换入、发件箱恢复保护（自动备份待实现） |
| [CLI](architecture/cli.md) | 命令的代码结构、`--json` 的结构与版本、退出码、添加账户前的登录检查、不覆盖文件 |
| [GUI](architecture/gui.md) | 选型、外壳与线程、视图结构、事件刷新、正文在 WebView 里（断网、图片、深色）、写信窗口、发件箱、主题与设置、已知问题 |
| [后台运行](architecture/background.md) | 关窗后常驻、单实例与唤起、睡眠唤醒、新邮件事件；通知、托盘、开机启动 |
| [MCP](architecture/mcp.md) | 经 MCP 把能力交给 AI agent：GUI 或 `catmail serve` 托管、只听本机的 HTTP 加 Tailscale、令牌与权限层级、限额、草稿上传与发信确认 |
| [日志](architecture/logging.md) | stderr 与数据目录里的日志文件、谁能写、记什么、轮转 |
| [测试](architecture/testing.md) | 假 IMAP / SMTP 服务器、真实 Dovecot 与 mailpit、GUI 的测试 |
| [打包](architecture/packaging.md) | Linux（CLI tarball、Flatpak 打包与权限）、macOS（磁盘映像、签名与公证）、Windows（Velopack 安装包与签名更新源）、发布流程、项目网站 |

## 数据目录

`Config::platform_default()`（`directories`）：Linux `~/.local/share/catmail`，macOS
`~/Library/Application Support/net.yangkx.catmail`，Windows `%APPDATA%\yangkx\catmail\data`。
CLI 和 GUI 都可用 `CATMAIL_DATA_DIR` 覆盖，CLI 另有 `--data-dir`。

| 路径 | 内容 |
|---|---|
| `catmail.db` | SQLite：账户、文件夹、邮件头与正文、草稿、队列 |
| `blobs/` | 原文、附件等内容寻址文件 |
| `lock` | 引擎的独占锁 |
| `gui.sock` | 之后的 GUI 启动唤起正在运行的那个所用的 socket（路径太长时在运行时目录，见[后台运行](architecture/background.md#单实例与唤起)） |
| `handoff/` | 前端交给其他程序的文件（如给浏览器的邮件页面） |
| `remote-images/` | 用户要求显示过的远程图片的缓存（见[正文与附件](architecture/bodies.md)） |
| `logs/` | 前端的日志文件和它的锁（见[日志](architecture/logging.md)） |

权限与清理约定：

- **目录与文件权限**：新建数据目录、内部数据库、blob、远程图片缓存及交接文件均严格限制为仅当前用户可访问（Unix 上收紧文件权限，Windows 继承父目录 ACL）；已存在的数据目录必须归当前用户所有，否则拒绝打开，防止共享目录下的符号链接攻击。
- **外部交接清理**：前端统一调用 `MailClient::hand_off` 在 `handoff/` 写入交接文件；引擎打开拿到锁时清空重建该目录，并在写入时顺带清理过期旧文件，避免在进程退出时误删外部程序仍在读取的文件。存储细节见[存储](architecture/storage.md)。
