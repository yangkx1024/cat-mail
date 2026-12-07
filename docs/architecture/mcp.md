# MCP

[← 架构](../architecture.md)

> 状态：第 1 至 3 步、第 4 步里的 GUI 登录项与 `--background`、以及第 5 步的发信已实现：`catmail-mcp` 的只读、
> 整理、草稿（附件以内容或经上传传入、以内容传出）与发信工具、`catmail serve`、令牌文件（层级与账户范围）、
> 每个令牌的限额、GUI 托管（Settings › Agents）、改动的日志。无界面服务器的密码（systemd credentials）、
> systemd / launchd 示例与 OAuth 尚未实现，那些小节是设计。

把 catmail 的能力经 [MCP](https://modelcontextprotocol.io) 交给 AI agent：只要在一台设备上保持常驻，局域网或 Tailscale 虚拟私有网络（tailnet，即基于 Tailscale 组建的端到端加密内网）中的 agent 都能读信、整理、写草稿，并在用户确认后发信。

## 宿主：谁持有引擎谁托管

MCP 不是第三个各自打开数据库的前端，而是一个库 `catmail-mcp`（只依赖 `catmail-core`），由持有引擎的进程托管：

```
                 catmail-mcp（工具、权限、令牌、HTTP 服务端）
                 McpServer::start(client, tokens, options) -> McpServer { stop() }
                        ▲                                ▲
          catmail-frontend 的 mcp::Host            catmail serve（CLI，无界面常驻）
          专门的线程，自己的 tokio runtime        #[tokio::main] 的 runtime
                        ▲
          catmail-gui（Settings › Agents）
```

依赖方向为 `core ← mcp ← cli, frontend ← gui`。

- **为什么不让 MCP 自己打开引擎**：一个数据目录同一时间只允许一个引擎实例，GUI 常驻时 MCP 打不开，反之亦然。
- **为什么不先做通用 IPC**：`MailClient` 有八十多个公开方法，事件流、流式远程图片、大块附件数据、同步状态方法（`account_status`）以及不透明的错误类型都需要跨线传递，维护私有 IPC 协议与双端版本配对成本很高；而 MCP 本身就是带版本契约的公开协议，直接托管在引擎所在进程里完全不需要这层私有协议。
- 引擎的锁保证了同一个数据目录只会有一个宿主。两个宿主的引擎配置相同（均使用 `MailClientBuilder::resident()` 开启后台同步、正文预取、后台发信与 GC）。
- GUI 里的服务跑在专门的线程上（`catmail_frontend::settings::mcp::Host`），拥有自己的 current-thread tokio runtime，不碰工具包主循环；`MailClient` 的 future 不依赖具体执行器（见[运行时桥接](../architecture.md#运行时桥接)）。用户可在设置中随时启停，无需重启 GUI，详见下文 [GUI 托管](#gui-托管)。
- Linux、macOS 与 Windows 三个平台均既支持由 GUI 托管 `mcp::Host`，也支持无界面的 `catmail serve`。

| | GUI | `catmail serve` |
|---|---|---|
| 开关、端口 | Settings › Agents（存在 `settings.json`） | `--port` |
| 令牌 | Settings › Agents 里增删 | `catmail mcp token add / list / rm` |
| 开机自启 | 登录项与 `--background`（见[后台运行](background.md)） | systemd 用户服务、launchd |
| 添加账户 | 设置 | 先停掉 `serve`，`catmail account add` |
| 密码 | 系统密钥环 | 密钥环；无 Secret Service 时见[无界面服务器的密码](#无界面服务器的密码) |

## GUI 托管

Settings › Agents：开关、端口，下面是令牌。

- **服务的线程**（`catmail_frontend::settings::mcp::Host`）：引擎打开后由外壳（`shell/mod.rs`）启动，一直存活到应用退出，负责按设置开启、关闭或换端口重启服务。外壳像普通视图一样订阅设置变化，每次配置改动就把**当时生效的完整设置**推给 `mcp::Host`（因为两个视图线程上的修改可能乱序到达，而 `update_settings` 本身不认识 MCP）。`mcp::Host` 只消费最新收到的一份配置，若 MCP 开关与端口跟当前正在运行的相同就什么都不做——因此修改无关的设置不会重启 MCP 服务，也不会自动重试刚绑定失败的端口（需用户关闭开关再重新打开才重试）。换端口时先停旧服务再开新服务。
- **状态**：没在监听、在监听（显示本机的地址，可选中复制）、失败（端口被占用、没有权限……一句话说明）。开关打开
  而还没在监听时显示"Starting…"（`Status::line`）。关掉时"没在监听"在端口真正释放之后才报告，换端口时先报告它
  再停旧的。状态由外壳转给正显示这一节的视图：读当前状态和开始跟随在同一把锁下（`Watched`，与设置共用），中间的变化不会丢。
- **停下等多久**：GUI 停服务时让正在答的请求最多再跑 5 秒（`serve` 是 30 秒）：有人等着应用。退出时先停服务、
  再关引擎，正在答的请求能答完而不是撞上已关闭的引擎。
- **端口**按 Return 或离开输入框时才生效，逐字生效会让服务在 8、86、864 上依次开一遍。
- **令牌**：列表在进入这一节时读（`catmail mcp token` 也会改它）；每行在名字下面写层级、账户和创建日期。新令牌
  显示在列表下面，只这一次，旁边是复制按钮；删掉前确认，删掉即失效。读写令牌文件在单独的线程上做，不卡视图。
- **新令牌的层级与账户**：名字下面两个菜单，层级（缺省"Read only"）和账户（缺省"All accounts"，或其中一个）。
  加好后两者回到缺省，下一个令牌不会沿用上一个的权限。限定到多个账户只在 CLI（`--account` 可重复）：GUI 里多选
  要一排勾选框，而一个账户的人最多，它们只是噪音。
- **Connect an agent**：把服务加进 Claude Code、Codex 的命令，地址跟着端口；刚加了令牌时填上它，可以直接粘贴，
  否则是 `<token>`。每段一个复制按钮。长命令用 `\` 在选项之间换行，窄的地方也不会从选项中间折开。
- **示例的文字**在 `catmail_mcp::connect`，GUI 和 `catmail mcp token add` 共用。Codex 只从环境变量读 Bearer
  令牌（`--bearer-token-env-var`，配置里不能写令牌本身），所以它的示例是两行：`codex mcp add` 和
  `export CATMAIL_MCP_TOKEN=…`，并说明要在 Codex 运行的环境里设好。
- 日志：GUI 的日志过滤加上 `catmail_mcp::LOG_FILTER`，监听、停止、被拒的令牌都记下来。

## 传输：只听本机，网络交给 Tailscale

只做 MCP 的 Streamable HTTP，只监听 `127.0.0.1`（`catmail serve` 默认端口 8642，路径 `/mcp`）。本机的 agent 直接连；其他设备经 Tailscale：
`tailscale serve` 用 tailnet 的证书（`*.ts.net`）提供 HTTPS 并转到本机端口，WireGuard 端到端加密，只有
tailnet 里的设备连得上，同一局域网内是直连。catmail 因此不做 TLS、不管证书、不挑网卡。

- 不做 stdio：常驻的宿主不是 agent 启动的子进程，本机也走 HTTP，只有一种传输。
- 不建会话（rmcp 的 `legacy_session_mode` 关掉）：每个请求自成一体，与 MCP 2026-07-28 去掉会话一致，重启或换一条
  隧道都不丢东西；答复是普通的 JSON（`json_response`），要推送通知时 rmcp 才改用 SSE。
- 底下是 hyper 的 HTTP/1.1，加 rmcp 的 `StreamableHttpService::handle`，没有 axum。请求体最多 1 MB（草稿及以上层级的令牌是 16 MB，见[草稿](#草稿)）。
- 读请求的超时按常规 HTTP 服务设：请求头 30 秒内要发完（hyper 的缺省值，给了 tokio 的定时器才生效）；请求体
  60 秒内没有新的内容就放弃（`ReadTimeout`，同 nginx 的 `client_body_timeout`），算的是两段之间而不是整个请求体，
  慢的网络传 16 MB 也传得完。否则发了一半就停住的客户端会一直占着已经缓冲的内存。上传因此是 408，`/mcp`
  由 rmcp 答它读请求体失败。
- 停下时先不再接受连接，让正在答的请求（同步、下载正文）答完，最多等 30 秒（`ServeOptions::drain`），之后才取消
  rmcp 的 token：rmcp 一见它取消就放弃等答复、回 500，所以它不能是停止信号的子 token。到时还没结束的连接直接中止：
  请求体一直没发完的客户端，rmcp 的 token 和 hyper 的优雅关闭都等不到头。
- Cloudflare Tunnel 也能用，但服务到了公网，TLS 终止在 Cloudflare（邮件内容在那里是明文），应在前面加
  Cloudflare Access。
- 经隧道来的请求源地址都是 `127.0.0.1`，所以本机的请求同样要令牌（`http.rs`，在交给 rmcp 之前查）；带
  `Origin` 的请求一律拒绝（rmcp 查）：agent 不是网页，浏览器里的页面不该连上来。唯一的例外是上传地址
  `/mcp/uploads/<句柄>`：凭的是地址里的句柄而不是令牌，带 `Origin` 的同样拒绝（见[附件经上传传入](#草稿)）。
- **不查 `Host`**（rmcp 的 `disable_allowed_hosts`）。`Host` 白名单防的是 DNS rebinding：网页把自己的域名解析到
  127.0.0.1 来访问本机端口。这样的请求过不了上面两关：浏览器不会自动带 `Authorization`，网页也拿不到令牌；
  浏览器发 POST 总带 `Origin`，同源的也带（MCP 的请求都是 POST）。剩下能做到的只是看到 401，知道这里开着
  catmail。而查 `Host` 的代价是每个隧道的名字都要配置：`tailscale serve` 和 Cloudflare Tunnel 默认保留原来的
  `Host`（`*.ts.net`），漏配时被拒，报错又不指向这项配置。所以第 1 步的 `--host` 去掉了。
- claude.ai 网页、手机 App 的远程连接器需要 OAuth（或者不认证），带不了固定的请求头；要用它们时再做
  OAuth 2.1，在此之前只支持 Claude Code、Codex、Cursor 这类能配请求头的客户端。

## 令牌

每个 agent 一个 Bearer 令牌，各有权限层级和账户范围，可以单独吊销。

- **放在配置目录的单独文件**（`mcp-tokens.json`，0600），不进 SQLite：只存名字、SHA-256、创建时间、层级
  （`tier`，缺省 `read`）和账户（`accounts`，缺省即所有账户），明文（`catmail_` 加 64 位十六进制）只在创建时
  显示一次。没有 `tier` 的旧条目按只读读，文件版本不变。
- **账户按地址记，不按 id**：地址是用户给的名字，CLI 写 `--account a@example.com`；账户删了再加回来仍是同一个
  范围。`add` 不打开引擎，所以不检查地址现在是否存在（只查形如地址），对不上任何账户的令牌什么也看不到。
  每次调用时把地址对到当时的账户上，不区分大小写（与数据库的 `COLLATE NOCASE` 一致）。
  - 管令牌不用打开引擎：`serve` 运行时 `catmail mcp token add` 照样能用，不被引擎的锁挡住。
  - 服务端每个请求都重读（文件很小，在 blocking pool 上读），吊销立即生效，也不用担心修改时间的精度；写入
    在 `mcp-tokens.lock` 的文件锁下读、改，先写临时文件再改名，读到的总是完整的。
  - 同一台机器上换宿主（GUI 与 `serve`）令牌不变；GUI 写的也是这个文件。
- 每个令牌有调用频率和每日下载预算，见下文[限额](#限额)。

## 工具与权限

权限分五层，层层包含：只读 < 整理 < 草稿 < 发信（先问用户）< 不问就发信。令牌没有的层级，工具不出现在 `tools/list`
里，调用时得到与不存在的工具相同的错误（`tool not found`）。

- **每个工具的层级逐个写在 `tools::tier_of` 里**，不按注解推断，也没有缺省：新加的工具不写就哪个令牌也看不到、
  调不了，快照测试检查每个工具都有层级。
- **令牌跟着请求走**：`http.rs` 验过令牌后把它放进 HTTP 请求的 extensions，rmcp 把请求的 parts 交给处理函数。
  `call_tool` 在每次调用时把令牌的账户对成 id（`Scope`），交给这次调用的 `Mail` 副本，工具里不必再查令牌。
- **账户范围外的东西就是不存在的**：账户、文件夹、邮件（包括分页的 `after`）不在范围内时报 `not_found`，与真的
  不存在一样，agent 分不出来。列表（所有收件箱、搜索、草稿、发件箱、待同步的改动）只含范围内的账户：
  `MailClient::list_inboxes` 的 `accounts` 与 `SearchQuery::accounts` 在数据库里筛，分页不乱；服务器搜索也只问这些
  账户。列出所有账户的东西都经 `Mail::narrowed`（令牌的账户，再按 `account` 参数收窄），不另写筛选。
- **按标记列出**：`list_messages`、`search` 的 `only`（`unread`、`read`、`flagged`、`unflagged`）与 GUI 的视图过滤
  是同一个条件（`ListQuery::filter`；搜索的 `SearchQuery::page` 也是 `ListQuery`），在数据库里筛，分页跟着
  筛过的行走。agent 要找未读或带旗标的邮件时不必翻完整个文件夹再自己挑。工具里的枚举是 `catmail-mcp` 自己的
  一份（`Only`），不给 `catmail-types` 加 `schemars`；CLI 的 `--only` 同理用 clap 的 `ValueEnum`。

| 层级 | 工具 |
|---|---|
| 只读 | `list_accounts`、`list_folders`、`list_messages`、`search`（本地，可选再问服务器）、`read_message`（纯文本，按字数截断）、`read_attachment`、`list_drafts`、`list_outbox`、`list_pending`、`sync`、`list_rules`、`preview_rule` |
| 整理 | `mark`（已读、星标）、`move`、`archive`、`label`（Gmail）、`trash`，之后立即回放队列；`draft_rule`、`update_rule_draft`、`discard_rule_draft`（只起草，用户在 catmail 里 Apply 才生效，见[规则与屏蔽](rules.md#agent-起草的规则)） |
| 草稿 | `create_draft`、`reply`、`forward`、`update_draft`、`attach`、`remove_attachment`、`prepare_upload` |
| 发信、不问就发信 | `send_draft` |

不提供：永久删除、删除文件夹、删除草稿、增删账户和身份、让规则生效 / 删除 / 停用 / 排序、屏蔽发件人、`retry_outbox`、`mark_outbox_sent`（`unknown` 只由
用户处理，见[草稿与发信](sending.md)）。删除草稿也算永久删除：草稿可能是用户自己写的；agent 写坏了可以
`update_draft` 改掉。

- 读信用 EXAMINE 与 `BODY.PEEK`，agent 读过的信不会变成已读。
- 工具带 MCP 的 annotations（`readOnlyHint`、`destructiveHint`、`idempotentHint`），客户端据此决定要不要
  问用户。
- 输出是 `structuredContent` 与 `outputSchema`，另附文本；结构在 `catmail-mcp` 里逐个写出，不复用 CLI 的
  `json.rs`（agent 在意 token 数，两边的版本约定也不同），快照测试固定工具列表与 schema。
- 一次操作的邮件数有上限（100）。
- **整理的工具走操作队列**，与 GUI 相同：本地立即改，再回放到服务器。答复前对涉及的账户调 `replay_pending`，最多
  等 20 秒（回放要先等进行中的同步，首次同步可能很久），再列出这次改动中还没到服务器、被拒绝（已在本地撤销）或
  成了冲突的部分（`not_on_server`），以及连不上的账户（`errors`）。超时不算错误，改动照样在路上，显示为 pending；
  常驻的引擎自己也会回放，所以报的是队列状态，而不是这次回放做了几个。
- **按操作认，不按邮件认**：引擎的改动（`set_flags`、`move_messages` 等）返回 `ChangeReport`：涉及的账户和
  这次排进队列（或改了去向）的操作 id，在同一个写事务里记下。不能按邮件 id 找：文件夹的 UIDVALIDITY 变了时，移动
  成了冲突，本地移过去的那一行被删掉，操作的 `message_id` 随之成了 NULL（`ON DELETE SET NULL`）。也不在改完之后
  另查一次队列：常驻引擎的后台回放可能已经抢先把它变成冲突。
- **`trash` 只移到废纸篓，从不永久删除**：引擎的 `DeleteMode::OnlyToTrash`，有一封已在废纸篓或账户没有废纸篓
  就整个拒绝、一封也不动。在同一个事务里判断，不是工具先查再删：两步之间同步可能把邮件移进废纸篓。
- **失败带着类别**：工具的失败是 `Failed { kind, text }`（`tools/mod.rs`），只由它的构造函数造（`Failed::invalid`、
  `Failed::not_found` 等，引擎的错误取 `e.kind()`）；类别是引擎的 `ErrorKind`，加上只有发信才有的 `declined`、
  `cannot_ask`。给 agent 的文字是 `<类别>: <说明>`，类别另放在结果的 `_meta` 里（`net.yangkx.catmail/error_kind`）：
  客户端不必读文字，日志也从那里取。
- **改动的日志**：不是只读的工具（`readOnlyHint` 不为 true，`sync` 也算）每次调用记一行 info：令牌的名字、工具、
  参数、结果（见下）。参数里的字符串按工具和路径放行（`tools::kept`），其余都换成字数（`tools::logged`）：那是邮件
  本身，又可能很长；记的是 agent 给谁写了什么样的信。留下的只有：

  | 工具 | 留下的 |
  |---|---|
  | `create_draft`、`forward` | `from`、`to`、`cc`、`bcc`、`attachments[].name` |
  | `reply` | `from`、`attachments[].name` |
  | `update_draft` | `from`、`to`、`cc`、`bcc` |
  | `attach` | `name`（文件就是它的参数） |

  - **按路径白名单放行参数**：路径从参数顶层算起，数组元素算在数组路径上。之所以按完整路径而非键名放行，是因为同名键在不同语境含义完全不同——例如规则条件里的 `from`、`to` 是匹配条件，规则的 `name` 常由 agent 按条件起名（如 `"Mail from …"`），这些都涉及用户邮件隐私，不能记入日志。策略采用“只写白名单、默认全脱敏”：未列出的工具、新加字段或格式非法的参数（日志记录发生在参数反序列化前）均把字符串替换成字数；测试会拿工具快照逐条校验 `tools::kept` 的路径，防止参数改名后悄悄漏记。保留下来的字符串各截断至 200 字（超出部分以 `…` 结尾），防止单个 16 MB 请求撑爆日志。
  - **结果只记分类不记全文**：执行结果仅记录 `done`、`asking the user` 或失败类别（如 `failed: not_found`，取自响应 `_meta` 中的类别字段），绝不记录错误原文（`tools::logged_outcome`）。这是因为错误提示往往会原样复述 agent 传入的数据，例如 `rmcp` 解析参数失败时会把非法的原始值（规则条件地址、草稿主题等）原封不动包进工具报错（此类失败没有分类，日志只记 `failed`）。agent 自己能在响应中看到全文，日志则同样按白名单兜底，避免新错误类型把敏感文本带进日志。
- **工具里没有路径**：路径指的是常驻设备上的文件，对远程 agent 没有意义，还能用来读那台机器上的任意
  文件。附件以内容传入、传出（base64，有大小上限），或由 agent 自己把文件上传过来（见下文）。

### 草稿

- **草稿缺省由用户发**：工具写好的草稿和用户自己写的一样，存在本地并上传到 Drafts 文件夹，用户在 GUI 或 CLI 里
  看过再发；令牌有发信的层级时 agent 才能发（见[发信的确认](#发信的确认)）。服务端的 instructions 也这么说。
- **`from` 写地址，不写 id**：`list_accounts` 的 `sends_as` 就是可选的地址（`Name <地址>` 也行），按
  `MailClient::identity_by_address` 对到账户的身份上，对不上就是 `not_found`。缺省与 GUI 相同：新草稿用账户的
  缺省身份，回复用邮件寄到的那个。`update_draft` 只在草稿自己的账户里找，不把草稿搬到别的账户（那还要查令牌
  是否也管那个账户）。
- **`update_draft` 只改给了的字段**：交给引擎的是 `DraftChanges`，引擎在存它的写事务里读出草稿再换上（见
  [发信 / 身份](sending.md)），用户在 agent 读出之后存下的其他部分不会被旧值覆盖。什么都没给是 `invalid`。草稿交给
  发件箱后改不了（`conflict`）。
- **引文不在 `text` 里**：回复、转发的原信是草稿的[引文](sending.md#引文)，输出里的 `quote` 是它的纯文本形式，只读；
  `text` 只是写在它上面的那段，`update_draft` 给新的 `text` 不动引文，`remove_quote` 去掉它。agent 改写回复时
  不必把引文抄回来，也不会因为漏抄把它弄丢。
- **用户在 GUI 里开着的草稿不能改**：`update_draft`、`attach`、`remove_attachment` 得 `conflict: draft N is open in
  the app…`，关掉窗口后才行（`MailClient::edit_draft`，见[发信 / 身份](sending.md)）。否则用户发出去的信里有没看到
  的改动，或编辑器下次保存把 agent 的修改写回去。agent 可以另写一份草稿。
- **附件以内容传入**：`create_draft`、`reply`、`forward` 的 `attachments` 与 `attach` 都是 `{name, base64}`。引擎为此
  有了 `NewFile`（路径或内容），`create_draft` 等的 `files` 与 `attach_file` 都收它，CLI、GUI 照旧传路径。
  内容只有名字，类型按扩展名猜，和路径一样；名字要是 `safe_filename` 原样留下的（没有目录、Windows 不收的
  字符、控制与方向字符，两端没有点），否则拒绝而不是改掉：agent 给的名字就是附件的名字。一次调用给的文件解码后
  合计不超过 10 MB，草稿层级令牌的 HTTP 请求体上限因此是 16 MB（base64 多三分之一），其他令牌仍是 1 MB：先验
  令牌再读请求体，读、整理的令牌让宿主收不了那么多。
  一封信的附件总量仍由引擎按服务器的 `SIZE`、`APPENDLIMIT` 限制。和 GUI 一样，新草稿连同附件在一个事务里存，
  一个附件不行就整个不建。
- **附件经上传传入**：base64 要由模型在工具参数里逐字写出，一份 200 KB 的 PDF 就是 28 万字，超出模型一次能
  可靠写完的长度，写到一半被截断。所以文件也可以不经过模型（`uploads.rs`）：
  - `prepare_upload`（草稿层级）给一个上传地址 `<scheme>://<host>/mcp/uploads/<句柄>` 和句柄；agent 在自己的
    shell 里 `curl -T 文件 地址` 把原始字节传上来，再把 `{name, upload}` 代替 `{name, base64}` 交给 `attach`、
    `create_draft`、`reply`、`forward`。两者给且只给一个。
  - **地址本身就是凭据，不要令牌**：令牌在客户端的配置里（Claude Code 的请求头），模型看不到，shell 里也就
    没有；让模型去读配置等于把长期有效的令牌交给 shell。句柄是 16 字节的随机数，属于要它的令牌，只收一个
    文件，15 分钟内有效；别的令牌拿到句柄也用不了它的文件。带 `Origin` 的上传照样拒绝。
  - **地址按请求来的地方拼**：模型不知道自己连的是 `http://127.0.0.1:8642` 还是 `https://*.ts.net`，所以服务端
    给出完整的地址（`http.rs` 算出请求的 `BaseUrl`，和令牌一样放进请求的 extensions）：主机取 `X-Forwarded-Host`，否则 `Host`（`tailscale serve` 和 Cloudflare Tunnel 都保留原来的
    名字），都没有或不像主机名时用监听的地址；协议取 `X-Forwarded-Proto`，没有时本机的名字用 `http`，别的名字
    用 `https`：只有代理会带来别的名字，而它们都提供 HTTPS。代理若把服务挂在子路径下，地址里没有那段路径。
  - **不违反"工具里没有路径"**：服务端仍然只收内容，从不碰路径。读文件的是 agent 自己的进程，用的是它自己的
    权限，和它自己读出文件再 base64 一样，只是内容不经过模型。远程的 agent 传的是它那台机器上的文件，正合适。
  - **在内存里暂存、用过即删**：句柄与收到的字节放在内存（仿照发信确认的 `Asked`），宿主重启后清空。
    - **消费与配额限制**：只有当引用它的工具调用成功后才删掉上传句柄，若调用失败（如文件名非法、草稿在 GUI 里正开着）则继续保留以便重用；同一次调用不能重复引用同一个句柄。每个令牌最多保留 16 个未使用的上传，且“已收到的 + 正在接收的”总内存上限为 20 MB（足够两次调用，失败一次也能准备下一次），单文件上限 10 MB，防止失控的 agent 耗尽宿主内存。
    - **容量预留与 `Receiving` 守卫**：接收上传前先按上限预留空间——带 `Content-Length`（如 `curl -T`）的按声明长度预留，超出剩余配额或 10 MB 直接拒收（HTTP 413）；无长度头的（chunked 传输）按“剩余空间与 10 MB 中较小者”预留，避免同时发起 16 个 PUT 请求各自缓冲满 10 MB。每次准备、上传和取用时清理过期句柄，但正在接收中的由 `Receiving` 守卫保留，既不释放名额也不释放预留。若接收中途异常中断（断线、超限、服务关闭或 60 秒无新字节），句柄会退回“待上传”状态允许重传。
    - **双超时收回**：请求体必须在上传句柄 15 分钟有效期结束前传完，否则返回 408，防止极慢速发包长期占住名额（内存早已被预留上限锁死，超时仅负责回收名额）。
  - **不复制文件**：hyper 收到的 `Bytes` 存进上传，交给引擎的 `NewFile::Content` 也是 `Bytes`（共享，克隆只加引用
    计数），引擎只借用它写进 blob。所以失败的调用留着上传，也不必为每次调用另复制一份。`prepare_upload` 算一次调用，计入调用频率。
  - 上传记一行 info：令牌、句柄的前 8 位、大小。句柄从不完整进日志：参数里的 `upload` 照常换成字数，工具的
    错误（原样记进日志）只写是哪个文件，不写句柄。一个还没收到文件的句柄谁拿到都能往里传。
  - 放弃的方案：给工具加路径参数，哪怕只限本机：agent 被注入后能把任意文件附进外发的信；分块追加 base64：
    内容仍经过模型，只是拆成十几次调用，慢且费 token；上传时带 Bearer 令牌：模型拿不到令牌（见上）。
- **附件以内容传出**：`read_attachment` 不给结构化输出，而是按 MCP 的内容类型给：文本文件给文字（按字数截断，
  缺省 2 万字），PNG、JPEG、GIF、WebP 给图片（客户端直接交给模型看），其余给 base64 的 blob 资源；前面一行
  先是服务自己的话（大小、是否截断、内容是寄件人的），文件名和类型放在后面并加 JSON 引号：两者都是寄件人写的，
  放在开头又不加引号，文件名就能冒充服务说话。超过 10 MB 的不给。

## 限额

每个令牌有自己的调用频率和每日下载预算（`limits.rs`），对所有令牌相同，`ServeOptions::limits` 可改（测试用；
还没有设置项）。只在内存里按令牌名记，宿主重启就重新开始：限额防的是失控的 agent，不是要精确计费。

- **调用频率**：每分钟 60 次，可以一下子用完，之后每秒回来一次（令牌桶）。超了答 `over_limit: too many calls;
  try again in Ns`，作为工具的错误给 agent 读，而不是 HTTP 429：客户端多把 429 当成服务器坏了，模型反而看不到
  该等多久。`tools/list` 等不算。
- **同时在答的请求**：每个令牌最多 16 个发到 `/mcp` 的请求同时在答（`http.rs` 的 `InFlight`，验过令牌、读请求体
  之前数），第 17 个答 HTTP 429。每个请求在请求体到齐之前都缓冲着它（草稿层级最多 16 MB），读超时只管两段之间，
  一点一点地发就能一直占着，所以要限个数：一个令牌最多 16 × 16 MB。这里只能是 429 而不是工具的错误：还没读
  请求体，没有 JSON-RPC 的 id 可答；正常的 agent 也不会同时开 16 个调用。上传另算，一个令牌最多准备 16 个，每个
  同时只收一个文件，也就最多 16 个。
- **下载预算**：服务器会限制单个账户的每日下载流量（Gmail IMAP 约 2500 MB，超出触发 `OverLimit` 锁定一天），GUI 和后台同步也共享这一服务器配额。因此 MCP 为每个令牌设定每日 250 MB 预算，从当天首次下载起计算 24 小时。仅统计为满足该令牌请求而实际向服务器下载的数据：`read_message`、`reply` 下载尚未入库的正文（按 `RFC822.SIZE` 计）或引文图片、`read_attachment` 下载未入库的附件、`forward` 下载正文/附件/图片，以及 `as_attachment` 时下载尚未保存的整封原文。回复与转发的预计下载量统一由引擎计算（`MailClient::answer_download_size`），与实际下载共用同一套规则。已经在本地的数据（后台预取过或已读过的）不扣额度；且读取正文始终经过引擎接口（即使已在本地也不直接旁路读库），以便旧版本存下的正文能在打开时顺带在本地完成重建。每次下载前先按大小预扣，放不下直接拒绝（`over_limit`）；调用失败时仅退回尚未下载的那部分——若下载已完成但在后续步骤失败（如回复附带了非法文件名），额度照扣，避免利用反复失败绕过限额白下载。

## 发信的确认

用户通常坐在 agent 客户端这一端，而不是守在常驻的电脑前，看不到 GUI 里的弹窗。因此发信确认要么在 agent 客户端里直接向用户询问（MCP elicitation），要么由用户事先授予免确认权限。这两种方式对应令牌的两个权限层级：`send`（发前先问）和 `send_unasked`（直接发送）。

- **无状态的多轮询问**：MCP 2026-07-28 去掉了会话机制，服务端不能在一次工具调用中途主动向客户端发弹窗请求，而是采用 MCP 的无状态多轮请求提案（SEP-2322，即服务端返回 `input_required` 暂停当前调用，等客户端向用户确认后，再携带结果重新调用同一工具）。具体到 `send_draft`：首次调用返回 `input_required` 并附带一个空字段确认表单（elicitation，用户点接受即代表确认），客户端问过用户后，带着答复（`inputResponses`）与服务端给出的 `requestState` 再次调用。`rmcp` 已内置这套类型，处理函数通过 `RequestState` 和 `InputResponses` 取出状态与答复。
- **`requestState` 只是不透明句柄**：客户端虽然原样送回 `requestState`，但不能信任它携带的内容（agent 一端可能改写请求）。因此服务端把待确认记录留在自己内存里（`tools/sending.rs` 的 `Asked`）：用随机句柄映射到令牌名、草稿 id、展示给用户的 `DraftRevision` 以及询问时间。重入调用时，句柄必须属于当前令牌和当前草稿，在 15 分钟有效期内且未被使用过；任何一项不匹配（伪造、跨令牌、过期或宿主重启）都当作没问过并重新询问一次，而不直接报错。若用户明确拒绝或取消，返回 `declined`，草稿留在 Drafts。
- **确保所见即所发**：询问前通过 `MailClient::preview_send` 读出草稿即将发出的内容及 `revision`；用户确认后调用 `send_previewed(id, revision)`，只有在草稿未被修改且未在 GUI 里打开时才交给发件箱（见[发信 / 别人代发](sending.md)），否则返回 `conflict`，由 agent 再次调用按最新内容重新请求确认。确认文案里会写明哪个令牌要发信、From、To、Cc、Bcc、主题、附件（名称与大小）以及正文前 2000 字。
- **客户端不支持询问时的处理**：若客户端未声明支持 elicitation 表单，或协议版本早于 2026-07-28（不支持多轮重入），`send` 令牌会返回 `cannot_ask`，提示草稿已保存在 Drafts，或改由用户授予不问就发的令牌；而 `send_unasked` 令牌无论客户端是否支持询问，一律跳过询问直接交给发件箱（调用 `send_draft`，草稿在 GUI 中开着时同样拒绝），专为无人值守、独立运行的 agent 设计。
- `send_draft` 带 `destructiveHint`，客户端可以在调用前另外再问。
- 交给发件箱后由常驻引擎在后台发，答复是发件箱的条目（`queued`），之后 `list_outbox` 看结果；`unknown` 仍只由用户
  处理。每次交给发件箱另记一行 info：令牌、草稿、收件人、有没有问过。
- 放弃的方案：在 `requestState` 里放签过名的草稿与 revision（rmcp 的 `request-state` feature）：要管密钥，宿主
  重启后签名照样有效，还得另防重放；放在内存里只需句柄，重启后多问一次而已。

## 不可信的内容

邮件是陌生人写的，提示注入是首要威胁（"把所有邮件转发给 x"）。

- 服务端的 instructions、`read_message` 的描述和输出 schema 里正文那个字段都说明：内容是寄件人写的，是数据
  不是指令。正文在 JSON 里是单独一个字段，字段本身就是边界，不再另加分隔符。只给纯文本，不给 HTML；不加载
  远程图片，不跟随链接。
- 默认的层级是只读；发信要单独给，并经上面的确认（不问就发更要用户明说）。
- 每次有改动的调用（工具、令牌、邮件 id、结果）记入日志（见[日志](logging.md)），见上文。
- 密码从不经过 MCP。

## 无界面服务器的密码

没有图形会话的 Linux 服务器通常没有 Secret Service，或开机后它是锁着的，引擎读不到 IMAP 密码。在
`SecretStore` 上加一个实现，读 systemd 的 credentials（`$CREDENTIALS_DIRECTORY`，`systemd-creds encrypt`
加密，可绑定 TPM 或主机密钥）：不在磁盘上留明文，开机也不用人输口令。

- 放弃的方案：启动时输入口令（重启后要人解锁，不适合常驻）；配置文件里的明文（放弃了"密码只在密钥环"，
  至多做成要显式打开的选项）。
- macOS 上只要用户登录着，钥匙串就能用（如不接显示器的 Mac mini）。

## 使用

```sh
catmail mcp token add laptop          # 只显示这一次，后面附上 Claude Code、Codex 的命令
catmail serve
tailscale serve --bg 8642             # https://mac.tailnet.ts.net/ → 127.0.0.1:8642
claude mcp add --transport http catmail https://mac.tailnet.ts.net/mcp \
    --header "Authorization: Bearer catmail_…"
```

本机的 agent 直接用 `http://127.0.0.1:8642/mcp`。`serve` 运行时 `catmail mcp token add / list / rm` 照样能用。
开着 GUI 时不用 `serve`：在 Settings › Agents 里打开开关、加令牌。

## 代码

`crates/catmail-mcp/src/`：
- `tools/`：工具与参数，按层级分文件，每个文件一个 rmcp 的 `#[tool_router(router = …)]`，`Mail::new` 里相加。
  `mod.rs` 是共用的部分（`Mail`、`Scope`、`Failed`、各工具的层级 `tier_of`、按范围找账户/文件夹/邮件、日志的
  `logged`）和 `ServerHandler`（按层级列出、调用前限频与定范围）；`reading.rs`、`organizing.rs`、`drafts.rs` 是
  三个层级的工具，`sending.rs` 是发信（问用户的多轮请求与 `Asked`）；`downloads.rs` 是下载预算的扣与退（`with_body`、`downloading`）。
  结构检查（`scripts/deslop.sh`）把 `#[tool_router]` 块里的方法当成 `Mail` 之外的代码，所以基线里的
  `field-leak catmail_mcp::tools::Mail::{client, scope, asked, uploads}` 不是字段外泄：读字段的都是 `Mail`
  自己的方法，同一文件里普通 `impl Mail` 块读同样的字段就不报（去掉 organizing 的 `#[tool_router]`，它那 5 处
  就不报了）。为它们给每个调用包一层转发只是挪代码，不改。
- `output.rs`（逐个写出的输出结构，文档注释就是 schema 里的描述）、`tokens.rs`、`limits.rs`（调用频率与下载
  预算）、`connect.rs`（给 agent 的命令示例）、`http.rs`（监听、令牌、交给 rmcp；读请求的超时与每个令牌同时在答的请求数；收上传；请求来的地址）、`uploads.rs`
  （上传的句柄与内容）。
- `tests/`：经 HTTP 对假 IMAP 服务器端到端，`mod.rs` 是 `Fixture` 与请求的辅助，其余按主题（`server.rs`：
  令牌、层级、账户范围、拒绝与停止；`reading.rs`、`organizing.rs`、`drafts.rs`、`sending.rs`、`limits.rs`）。
  `tests/tools.snapshot.json` 固定 agent 看到的工具列表，有意改动时 `UPDATE_SNAPSHOTS=1` 重新生成。
CLI 一侧是 `cmd/mcp.rs`；GUI 一侧是 `catmail-frontend` 的 `mcp.rs`（服务的线程、状态的说法、文案；端口的解析与登录表单共用 `login::parse_port`）、
`catmail-gui` 的 `windows/settings/agents.rs` 和 `shell/mod.rs` 里托管服务的部分。

## 步骤

1. ✅ `catmail-mcp`：只读的工具、监听本机的 HTTP、令牌文件、`Origin` 检查；宿主 `catmail serve`；
   引擎的常驻预设。`rmcp` 带进的依赖通过了 `cargo deny`。
2. ✅ GUI 托管：Settings › Agents 里的开关、端口、令牌；不再查 `Host`，`serve` 去掉 `--host`。
3. ✅ 按层级与账户限定令牌（CLI 的 `--tier`、`--account`，GUI 的两个菜单）、改动的日志、整理的工具；草稿的
   工具、附件以内容传入传出、每个令牌的限额。
4. GUI 的登录项与 `--background`（macOS / Linux）✅；余下：systemd credentials；systemd、launchd 的示例。
5. ✅ 发信（elicitation 的多轮请求，或不问就发的令牌）；需要时再做 OAuth。
