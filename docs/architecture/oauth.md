# OAuth 登录（Microsoft 与 Google）

[← 架构](../architecture.md)

> 状态：已实现（#433）：types / store / proto（#435、#436）、core（#438、#439）、CLI（#440）、GUI（#441）。
> Outlook.com 和 Gmail 个人账户上实测过授权、IMAP 和 SMTP 的 XOAUTH2、刷新、发信、被拒时的应答（2026-12-01），
> CLI 的添加、同步、重新登录也在 Outlook.com 上试过。还没实测：Microsoft 365 工作 / 学校账户（token 长度、
> 自动存已发送、Message-ID、`proxyAddresses`）、Windows keyring 实存、Flatpak 里的 `open_url`；文中标"待实测"
> 的地方还可能改。发布前还要做的见[发布](#发布)。

用 OAuth 2.0 登录 Microsoft 和 Google 账户后，IMAP 和 SMTP 统一改用 SASL XOAUTH2 认证。适用范围包括：

- Outlook.com（含 Hotmail、Live）个人账户与 Microsoft 365 工作 / 学校账户；
- Gmail 个人账户与 Google Workspace 账户。

登录完成后，邮件同步与发信流程与密码账户完全相同，仅登录认证方式不同。

## 范围与理由

推翻 2026-10-23 不做 OAuth2 的决定（`.agents/note/remove-oauth2-extension-points-2026-10-23.md`）：

- **Outlook.com 只接受 OAuth**：个人账户的 IMAP / SMTP 早已关掉密码登录，没有应用专用密码可用。
- **Microsoft 365 的密码登录也要没了**：Exchange Online 的 SMTP AUTH 基本认证 2026 年 12 月底起默认关闭，
  2027 年下半年公布彻底移除的日期（消息中心 MC786329，2026-01 修订）。IMAP 的基本认证早已关闭。
- **Gmail 的应用专用密码门槛高、能力受限**：要先开两步验证，Workspace 管理员可以禁用；用户期待的是
  "用 Google 登录"。应用专用密码继续支持，OAuth 是另一条路。

当时不做的理由在 Google 一侧仍然是发布的门槛，但不影响开发（见[应用注册 / Google](#google)）。

不做：

- Gmail API、Graph API、EWS：协议仍是 IMAP / SMTP。
- 主权云（GCC High、世纪互联），它们的登录端点和服务器都不同。
- 应用级访问（client credentials、Microsoft 的 `IMAP.AccessAsApp`、Google 的域范围委派），那是给服务端
  程序的。
- 设备码登录：Google 的设备码流程不允许 Gmail 的权限，没有浏览器的机器改用[粘贴回调地址](#没有浏览器的机器)，
  两家一样。
- 共享邮箱、以别的地址发信的身份经同一个 OAuth 登录发出（见[待定](#待定)）。

## 两家的差异只是数据

两家走同一套代码：授权码 + PKCE + 本机回调、XOAUTH2、刷新、重新授权。差异收在一张表里，
`catmail-core` 的 `OAuthProvider { Microsoft, Google }` 各对应一份常量：

| 项 | Microsoft | Google |
|---|---|---|
| 授权端点 | `https://login.microsoftonline.com/common/oauth2/v2.0/authorize` | `https://accounts.google.com/o/oauth2/v2/auth` |
| token 端点 | `https://login.microsoftonline.com/common/oauth2/v2.0/token` | `https://oauth2.googleapis.com/token` |
| scope | `https://outlook.office.com/IMAP.AccessAsUser.All`、`https://outlook.office.com/SMTP.Send`、`offline_access`、`openid`、`profile`；授权时另加 `https://graph.microsoft.com/User.Read`（见"发件地址"） | `https://mail.google.com/`、`openid`、`email`、`profile` |
| 要 refresh token 的方式 | scope 里的 `offline_access` | 参数 `access_type=offline`；还要 `prompt=consent`，否则再次授权时不给 refresh token |
| client secret | 无（公共客户端） | 有，桌面应用类型的 secret 不算秘密，照样编进程序、换 token 时带上 |
| 登录名（id token 的声明） | `preferred_username` | `email` |
| IMAP | `outlook.office365.com:993` TLS | `imap.gmail.com:993` TLS |
| SMTP | `smtp.office365.com:587` STARTTLS（个人账户实测可用，只提供 `LOGIN XOAUTH2`） | `smtp.gmail.com:465` TLS |
| refresh token 轮换 | 每次刷新都换一个新的（个人账户实测） | 不换，刷新的返回里没有 refresh token（实测） |
| 服务器自动存已发送 | 会（个人账户实测；365 待实测），Message-ID 会被换掉 | 会（实测，已有的 `gmail_server` 猜测），Message-ID 不变 |

别的都是查表：读登录名的声明、`server_saves_sent` 的猜测，以及找发件地址（只有配了 Graph 的服务商，即
Microsoft，见下文"发件地址"）。

## 应用注册

两家各注册一个客户端，client id 编进 `catmail-core`（`oauth.rs`），构建时可用环境变量
`CATMAIL_MICROSOFT_CLIENT_ID`、`CATMAIL_GOOGLE_CLIENT_ID`（`option_env!`）换掉，自己从源码编译的人可以用
自己的注册；设成空串就关掉那家。Google 的 client secret 不进仓库，只从构建环境的
`CATMAIL_GOOGLE_CLIENT_SECRET` 来，没有它就不提供 Google。发布的包由 release workflow 从仓库的 Actions
secret 带上它（见 [打包](packaging.md#发布)）；本地构建要用 Google 就自己设。

自己从源码编译、并用自己注册的应用时，可以把这些变量写进个人的 `~/.cargo/config.toml`，不用每次在
shell 里导出：

```toml
[env]
CATMAIL_MICROSOFT_CLIENT_ID = "..."
CATMAIL_GOOGLE_CLIENT_ID = "..."
CATMAIL_GOOGLE_CLIENT_SECRET = "..."
```

`cargo` 会把它传给编译，shell 里导出的同名变量仍然优先，改值也会触发重新编译。

`MailClient::oauth_providers` 给出配置齐了的服务商，前端据此显示登录按钮。

### Microsoft

在 Microsoft Entra 注册公共客户端：

- 支持的账户类型：任何组织目录中的账户和个人 Microsoft 账户（`AzureADandPersonalMicrosoftAccount`），端点用
  `/common`。
- 平台：移动和桌面应用程序，重定向 URI `http://127.0.0.1`（在清单里写；本机回环地址匹配时忽略端口）。用
  `127.0.0.1` 而不是 `localhost`：浏览器可能先把 `localhost` 解析成 `::1`，而 Entra 不支持 IPv6 回环。
- 委托权限：Office 365 Exchange Online 的 `IMAP.AccessAsUser.All`、`SMTP.Send`。
- **发布者验证**：很多 Microsoft 365 租户只允许用户自己同意已验证发布者的应用，否则要管理员同意。发布前做
  （要有 Microsoft AI Cloud Partner Program 账号）。个人账户不受影响。

### Google

在 Google Cloud 建项目，OAuth 客户端类型选"桌面应用"（本机回环重定向，任意端口），同意屏幕的用户类型选
"外部"。

- `https://mail.google.com/` 是**受限权限**（Restricted Scope），而 IMAP / SMTP 只能使用这一权限。因此必须通过 Google 的受限权限审核：将首页和隐私政策放在已验证域名下，说明用途并提交演示视频。
- **年度安全评估（CASA）**：根据 2026-12 时的 Google 帮助文档（Restricted Scopes、Security Assessment、验证 FAQ），申请受限权限的应用每年都要接受安全评估，并没有针对"数据仅存本机"或桌面应用的豁免条款（早期文档中"仅限从第三方服务器访问数据的应用"这一例外已不在现有文档中）。评估等级由数据敏感度、用户规模与 Google 内部风险指标决定，其中 Tier 2 允许自行扫描。目前按需要接受评估来做准备，最终以 Google Trust and Safety 联系时的结论为准。
- **MCP**：Google Workspace User Data and Developer Policy 已将 MCP 纳入适用范围，要求应用提供细粒度的用户确认机制（"granularly require users to confirm the MCP, tool, skill, or other agentic behavior invocation"，未明确要求每次调用都确认还是授权一次即可），并防范提示注入。同时，Limited Use 政策只允许在界面可见且经用户同意的功能中向第三方传输数据。
  - **项目立场**：MCP 对经 Google 登录的账户同样开放，不另设限制。邮件属于用户本人，同步到本机后交给哪个 agent 使用由用户决定。catmail 默认关闭 MCP，令牌由用户自行创建并按权限层级与账户范围限定；发信必须在 agent 客户端内逐封确认（`send_unasked` 需用户专门创建）；邮件正文作为不可信数据而非指令交给 agent（见 [MCP / 不可信的内容](mcp.md#不可信的内容)）。这符合 Limited Use 中"由用户发起、经用户同意"的数据传输要求。
  - **审核呈现**：审核时将如实说明这一设计，并在演示视频中完整展示创建令牌、限定层级与账户以及发信确认流程（网站隐私政策也作同样说明）。如果 Google 后续要求读信等工具调用也必须逐次确认，届时再单独为 Google 账户加上，不预先过度设计。
- **审核通过之前**：发布状态只能是"测试"，最多 100 个测试用户，refresh token 7 天就失效。发布的包照样
  带着 Google 的登录按钮，测试用户以外的人点了会被 Google 的页面拦下。代码不等审核，和 Microsoft 一起做完、
  一起测。
- Workspace 管理员可以禁止用户授权未经允许的应用或高风险的 Gmail 权限，那时服务器的拒绝原文照样显示。

## 登录流程

一次授权换来：access token（约一小时过期）、refresh token（长期）、id token（只用来读登录名和显示名）。
IMAP 和 SMTP 的权限在同一个 token 里。

### 授权码 + PKCE + 本机回调

1. core 在 `127.0.0.1` 的随机端口上监听，生成 `state` 和 PKCE 的 `code_verifier`（S256）。
2. 按表拼出授权 URL：`client_id`、`response_type=code`、`redirect_uri=http://127.0.0.1:<端口>/`、`scope`、
   `state`、`code_challenge`、`code_challenge_method=S256`，加上该服务商要 refresh token 的参数；
   Microsoft 加 `prompt=select_account`（已登录多个账户时让用户选）。重新授权时加 `login_hint`。
3. 前端在系统浏览器里打开它。不用内嵌 web view：密码管理器、硬件密钥、已登录的会话都在用户的浏览器里，
   也是 RFC 8252 的建议；Google 还会拒绝内嵌 web view 里的登录。
4. 监听器一个个接连接，`state` 不对的回 400 继续等；对的读出 `code` 或 `error`，回一个"可以关掉这个页面了"
   的小页面，然后关掉监听。10 分钟没等到算超时；前端取消就是丢掉等待的 future。只是读一行请求、回一个
   页面，手写即可，不为它给 core 加 HTTP 服务端的依赖。
5. 向 token 端点 POST `grant_type=authorization_code`，带 `code_verifier`（Google 还带 `client_secret`）。
6. 从 id token 读登录名（IMAP / SMTP 的用户名）和 `name`（第一个身份的显示名）。只解开 JWT 的载荷、不验
   签名：它是经 TLS 直接从 token 端点拿到的（OIDC Core 3.1.3.7 允许以此代替验签）。

### 没有浏览器的机器

跑 `catmail serve` 的服务器上没有浏览器。CLI 照样打印授权 URL、照样监听，同时从标准输入读：用户在任何
设备的浏览器里打开 URL 登录，最后跳到 `http://127.0.0.1:<端口>/?code=…` 打不开，把地址栏里的整个地址粘回
终端。粘回的地址和回调一样要核对 `state`。两边先到的那个算数。一套机制两家通用。

### 刷新

POST `grant_type=refresh_token`，同样的 scope（Google 带 `client_secret`）。返回里有新的 refresh token 就先
写回 keyring，再用 access token。返回的 `scope` 不列 `offline_access`、`openid`、`profile`（Microsoft 实测），
有没有 refresh token 只看返回里有没有这个字段；Google 刷新时一直不给（实测），留着原来的。

### 发件地址（Microsoft）

XOAUTH2 认证使用登录名，而邮件 `From` 头使用发件地址，数据模型中两者本就分开。在 Microsoft 账户上，这两者常常不一致：
- Microsoft 365 账户的登录名（UPN）未必是邮箱的主地址；
- Microsoft 个人账户的登录名可以是第三方邮箱（如 Gmail 地址），此时 id token 中的 `preferred_username` 返回的就是该第三方地址。

实测用第三方登录名发信存在投递问题：用登录名为 Gmail 地址的个人账户发信时，若 `From` 填该 Gmail 地址，Exchange 虽然允许发出，但邮件签名域名（`outlook.com`）与 `From` 域名不匹配，Gmail 会将其标为"通过 outlook.com"并归入垃圾邮件。改用账户自身的 `outlook.com` 别名后，SPF、DKIM 与 DMARC 全部为 `PASS`（新启用的地址首次发信仍可能因内容特征被 Gmail 判为垃圾邮件，这是收件方对新发件人的风控判断，与发信方式无关）。因此，不能简单把登录名直接当作 `From` 地址。

为了给出正确的发件地址，登录时从两个来源并行收集账户可用地址、汇总成候选列表：如果候选不止一个就让用户选择，只有一个则直接使用。两个来源都是尽力而为，任一来源失败只会导致候选减少，不会使登录失败。

- **Microsoft Graph**：授权时额外申请 `https://graph.microsoft.com/User.Read` 权限，与收发信权限一起同意。
  - 由于 Microsoft 换取 token 时一次只能指定单一服务的权限（混用会在换 token 时返回 `AADSTS70011`，已实测），因此流程分两步：先用授权码换取收发信的 access token 和 refresh token，再用这个 refresh token 单独换一个 Graph access token，读完地址后立即丢弃（之后的常规刷新不再请求 Graph）。若此次换取带来了新的 refresh token，则立即更新保存。
  - 区分个人账户与工作/学校账户的依据是 id token 中的 `tid`：个人账户的租户 ID 固定为 `9188040d-6c67-4c5b-b112-36a304b66dad`。
  - **个人账户**：v1.0 的 `/me` 接口只返回登录名，即使加 `$select` 也不返回其他地址（已实测）；只有 beta 接口 `/me/profile/emails` 会列出全部别名（包含第三方地址、自定义域名、用户创建的 `outlook.com` 地址及系统生成的 `outlook_<id>@outlook.com`），但不标记主地址（已实测）。由于 beta 接口可能变动，只作为补充来源。
  - **工作 / 学校账户**：读取 v1.0 `/me` 的 `mail` 字段和 `proxyAddresses` 中的 `smtp:` 项，其中大写的 `SMTP:` 为主地址（待实测）。
- **已发送文件夹**：拿到 token 后用 IMAP 登录一次，读取带 `\Sent` 标记的文件夹中最近 50 封信的 `From` 头（使用 `BODY.PEEK[HEADER.FIELDS (FROM)]`，不改变已读状态）。如果用户在 Outlook 网页版或客户端发过信，这里通常就是他实际使用的发件地址。这种方式无需额外权限且接口稳定；新账户此处为空。
- **过滤**：个人账户只保留微软自家域名（`outlook.com`、`hotmail.*`、`live.*`、`msn.com` 等，按域名第一段识别）的地址，既防止用第三方地址经 Exchange 发信进垃圾邮件，也顺带滤除以前误用第三方地址发信而在"已发送"中留下的记录。工作账户若读到了 `proxyAddresses`，则只保留其中的地址；读不到时不作过滤。
- **预选与兜底**：
  - **多个候选时的预选顺序**：已发送里最近用过的地址 → 在候选列表中的登录名 → 主地址（若已知） → 第一个候选。界面同时提供"其他"选项供手动输入。
  - **两个来源都找不到可用地址时**：如果登录名本身属于微软自家域名，就直接采用；否则让用户手动填写，并提示直接用非微软域名的登录名发信容易被收件方判为垃圾邮件。
- **后续修改**：选定的地址只作为账户首个身份的初始地址，之后在身份设置中仍可随时修改。
- **实现**：Graph 请求在 `catmail_proto::graph`（`Graph::me`、`Graph::profile_emails`）；候选收集在 `catmail-core/src/oauth/addresses.rs`。两个来源并行读取，各自限时 20 秒；其中换取 Graph token 本身不设独立超时，避免在 refresh token 已轮换的瞬间中断导致新 token 丢失（由 `OAuthGrant` 当场完成轮换更新）。地址收集仅在首次添加账户（`oauth_sign_in`）换完 token 后执行，重新登录（`oauth_sign_in_again`）不执行。已发送文件夹的查找复用发信存副本的逻辑（`send::find_sent`），先按序号取 UID 再只取 `From`。是否查询 Graph 由 `OAuthSetup::graph` 统一控制，测试时指向 testkit 的 `FakeGraph`。

## 凭据与存储

- **`accounts.auth`**：存储登录方式列 `TEXT NOT NULL DEFAULT 'password'`，取值为 `password` | `microsoft` | `google`。该列在 `0.1.0` 发布前已写入 `0001_init.sql`（`0.1.0` 发布后迁移文件只增不改）。Rust 侧对应 `catmail_types::AccountAuth { Password, OAuth(OAuthProvider) }`，`Account` 结构体新增 `auth` 字段。
- **keyring 只存 refresh token**：继续存放在账户现有的 `secret_key` 下（`SecretStore` 为字符串 KV，无需修改）。access token 仅保存在内存中，引擎每次启动后做一次刷新。这样设计有两个原因：
  - 避免每小时向系统密钥环写入一次；
  - Windows 凭据管理器单条记录上限为 2560 字节，`windows-native-keyring-store` 按 UTF-16 编码存储后最多只能存约 1280 个字符，而 Microsoft 的 access token 经常超出这一限制（个人账户实测 1420 个字符）。refresh token 短得多（Microsoft 个人账户实测 481 个字符，Google 127 个字符、access token 253 个字符），单条即可容纳。工作 / 学校账户的 token 长度尚待实测；如确实超限，再按 `<key>`、`<key>.1` 分段存储。
- **发件身份**：账户自动创建的首个发件身份 `secret_key` 为 NULL，本就语义为"使用账户的登录凭据"，对 OAuth 账户即复用账户 token，无需改动。后续额外添加的发件身份（如 Resend）仍使用各自独立的密码。
- **`catmail_proto::Credentials`**：改为 `{ username, secret: Secret }`，其中 `enum Secret { Password(SecretString), Bearer(SecretString) }`。这是协议层对登录凭据的抽象，不区分具体 OAuth 服务商。`connection.rs` 中合并共享同一 SMTP 登录的发件身份逻辑，从比较密码改为比较 `secret`，语义不变。

## 协议

XOAUTH2 的初始应答：`base64("user=" 用户名 "\x01auth=Bearer " token "\x01\x01")`。

- **IMAP**：`Secret::Bearer` 要求 `AUTH=XOAUTH2`，没有就是 `Unsupported("XOAUTH2")`。现有的
  `Connection::authenticate`（`crates/catmail-proto/src/imap/connection.rs`）发 `AUTHENTICATE XOAUTH2`、
  在第一个 `+` 后回初始应答；不必用 SASL-IR。
- **失败时的第二个挑战**：Gmail 失败时先回 `+ <base64 json>`，按 XOAUTH2 的约定客户端回一个空行，服务器才
  回 tagged NO；Exchange 直接回 NO。现有代码对第二个挑战回 `*`（取消），Gmail 会回 BAD，原因就丢了。
  所以第二个挑战的回答跟着机制走：XOAUTH2 回空行，PLAIN 照旧回 `*`（`credentials.rs` 的
  `Sasl::after_refusal`，IMAP 和 SMTP 共用）。
- **SMTP**：`AUTH XOAUTH2 <初始应答>`，235 成功。回 334（带错误 JSON 的挑战）就发一个空行，拿到 535。
  4xx 照旧当作暂时失败。
- `535 5.7.139 ... SmtpClientAuthentication is disabled`（Microsoft）这类拒绝，重新登录也解决不了，要管理员
  打开，所以服务器的原文必须显示出来。
- 实测的拒绝（编造的 token，个人账户）：
  - Gmail：两边都先给挑战 `{"status":"400","schemes":"Bearer","scope":"https://mail.google.com/"}`，回空行后
    IMAP 是 `NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)`，SMTP 是两行的
    `535 5.7.8 Username and Password not accepted. …`。
  - Microsoft：没有挑战，IMAP 直接 `NO AUTHENTICATE failed.`，SMTP 直接
    `535 5.7.3 Authentication unsuccessful [<服务器> <时间> <id>]`。
  - 两家的原文都不说是 token 过期还是别的原因，所以"拒绝后强制刷新再试一次"（见下文）不能看原文分情况。

## 引擎

### 取凭据

`account_credentials`（`crates/catmail-core/src/engine/connection.rs`）按 `account.auth` 分两路：密码照旧
读 keyring；OAuth 向引擎的 token 缓存要 access token：离过期还有 5 分钟以上就用缓存，否则刷新。

- 每个账户一把异步锁，同一时刻只刷新一次：连接池的多条连接、同步、发信同时要 token 时只发一个请求。
- keyring 读写照旧放在 `blocking()` 里，HTTP 请求是 async 的；取凭据整个是 async 的（它现在已经是）。
- 缓存在内存里，按账户；删除账户、重新授权时清掉。
- 一个数据目录只有一个引擎（锁文件），不会有两个进程同时轮换同一个 refresh token。
- **token 端点客户端**：HTTP 请求放在 `catmail-proto` 的 `oauth` 模块，端点与注册参数由调用方通过 `Registration` 传入，各服务商常量留在 `catmail-core`。现有的 `catmail_proto::http` 仅用于下载远程图片，不复用。模块包含三个部分：
  - `Authorization`：管理一次登录。生成 `state` 与 32 字节随机 PKCE verifier，拼接授权 URL（调用方额外参数排在标准参数之后）；`code_from` 从本机回调或用户粘贴的地址中解析授权码，若 `state` 不匹配或缺少 `code` 则返回 `NotTheAnswer`，若带 `error` 则返回 `Declined`；`exchange` 用授权码换取 token，支持可选的 `scope` 参数（供 Microsoft 指定目标服务）。
  - `Loopback`：监听 `127.0.0.1` 的随机端口，并发接收连接。如果浏览器预连接后超过 10 秒未发送请求，则主动关闭该连接以免阻塞其他连接；对无关请求（如 `favicon.ico` 或旧标签页请求）返回 HTTP 400 并继续等待。监听本身不设总超时，由调用方控制并在取消时直接丢弃 future。
  - `TokenClient`：以表单 POST 请求 token 端点，不跟随重定向，响应限制在 256 KiB 以内。响应若包含 OAuth `error` 则返回 `Refused` 并保留原文，其中 `needs_sign_in()` 识别 `invalid_grant`、`interaction_required`、`login_required` 与 `consent_required`。id token 仅解码载荷读取声明（`IdToken::claim`）。

### 登录被拒与重新授权

- **新错误 `Error::Reauthorize`（`ErrorKind::Reauthorize`，字符串 `"reauthorize"`）**：表示用户必须重新登录才能恢复。当 token 端点返回 `invalid_grant` / `interaction_required`，或 keyring 中找不到对应 token 时产生。导致 `invalid_grant` 的原因很多（用户撤销授权、修改密码导致 Google 吊销 Gmail 权限、长期未使用、Google 测试状态 7 天有效期、Microsoft 触发 MFA 或条件访问等），客户端统一按需重新登录处理。
- **本地记忆与短路**：一旦触发过一次 `Reauthorize`，引擎就在内存中标记该账户需要重新登录。此后直接返回 `Reauthorize`，不再请求 token 端点，直到用户完成重新授权或引擎重启。
- **IMAP / SMTP 拒绝 Bearer 登录**：若被拒的 access token 来自缓存，引擎会先丢弃缓存、强制刷新并重试一次登录；若刚刷新的 token 仍被拒，才返回 `SignInRejected`（`kind` 仍为 `auth`）并附带服务器原文（如邮箱关闭 IMAP、租户禁用 SMTP AUTH 或 Workspace 管理员禁用本应用）。这样即使 token 提前失效或被提前吊销，也能靠静默刷新恢复，不会直接误判为登录被拒而触发 15 分钟的后台同步退避。首次添加账户时使用的是刚换来的 token，被拒则直接报 `SignInRejected`。
- **错误提示区分**：`AuthFailed` 文案固定提示检查用户名和密码，只用于密码账户；OAuth 账户使用 `SignInRejected`，提示 IMAP 或 SMTP 服务可能已被关闭。
- **重试节奏**：`watch.rs` 对 `Reauthorize` 的退避与 `AuthFailed` 相同，等到下一次完整同步再尝试（该错误在本地即短路返回，不会发出网络请求）；`search_slot.rs` 和 `body/prefetch.rs` 对 `AuthFailed` 的暂停逻辑同样覆盖 `Reauthorize`。
- **其他 token 端点错误**：无法连接、5xx（无论响应体是否含 `server_error` 等 OAuth 错误码）或 `temporarily_unavailable` 映射为 `Network` 并照常重试；`invalid_client` 或 `unauthorized_client`（应用注册配置有误）映射为 `Internal` 并附带原文。
- **状态查询与 CLI 退出码**：`ServerProblem` 新增 `needs_sign_in()`，供前端展示"重新登录"操作；`login_rejected()` 对 `Reauthorize` 同样返回 `true`，后台同步、搜索与预取均据此暂停。CLI 下退出码仍为 1（Failed）。
- **重新授权后的恢复**：`reauthorize` 成功后调用 `Engine::signed_in_again`，清除账户状态中的登录被拒标记，把发件箱中依赖账户登录的待发邮件提前到立即可发送（包括所有待存入已发送的条目，以及未设置独立 SMTP 密码的身份的待发信；`unknown` 状态仍等待用户处理），并唤醒后台同步与发件箱。拥有独立 SMTP 密码的发件身份未参与本次重新登录，其发送记录和退避时间保持不变。
- **并发刷新与删除竞态**：
  - 删除账户时，必须持有该账户 token 缓存的锁再删除 keyring 条目。
  - 写入新 refresh token（刷新轮换或重新授权获得）时，锁的所有权直接移交给阻塞写线程内的存储操作（`store_refresh`），写完才释放锁。这样即使调用方被取消，删除操作也必须等写入彻底完成后才能拿到锁，不会出现刚删除又被写回的竞态。
  - 刷新请求在独立的后台任务中执行，即使调用方在收到 token 端点答复前取消，新换得的 refresh token 也不会丢失，而是先写入内存缓存再写回 keyring。若在请求期间账户被删除，请求直接中止。

### 保存到已发送

Exchange Online 和 Gmail 都会自动将经由自家 SMTP AUTH 发出的邮件存入"已发送邮件"（Outlook.com 个人账户实测会存入带 `\Sent` 标记的 `Sent`；Microsoft 365 待实测）。客户端将这一服务商特性记录在常量表（`Provider::saves_sent`）中，并在添加 OAuth 账户时写入 `accounts.server_saves_sent`。`Identity::server_saves_sent` 的自动判断条件为：账户是 `gmail_server` 或 `server_saves_sent` 为真，且该发件身份使用账户自身的登录凭据、经同域 SMTP 发信（无需枚举具体服务商；Gmail 账户在首次连上服务器前即可知晓）。用户手动设置仍然优先。

Outlook.com 会替换经其 SMTP 发出的邮件的 Message-ID（改为 `<…@….prod.exchangelabs.com>`），收件人收到的邮件与服务器自动存入已发送的副本使用同一个新 Message-ID（个人账户实测；365 待实测），因此回复引用和会话关联不会断开。按 Message-ID 在 Sent 中查重（见 [sending.md](sending.md#保存到-sent)）仅在 catmail 自己执行 APPEND 时触发，此处自动跳过；如果用户手动将该设置改写为"不会自动存"，catmail 额外 APPEND 的副本将保留原 Message-ID，服务器上会出现两份。

## 门面 API

```rust
impl MailClient {
    /// 为添加账户开始登录：在本机回环地址上等浏览器回调；返回的 SignIn 带要打开的 URL。登录的结果带
    /// 账户能用来发信的地址。
    pub async fn oauth_sign_in(
        &self, provider: OAuthProvider, login_hint: Option<String>,
    ) -> Result<SignIn>;
    /// 为重新登录开始登录：服务商和登录名取自账户，不找发件地址。
    pub async fn oauth_sign_in_again(&self, account: AccountId) -> Result<SignIn>;
    /// 用一次登录的结果添加账户：服务器用预设，用户名取登录名，地址缺省取预选的候选地址。
    pub async fn add_oauth_account(
        &self, grant: OAuthGrant, email: Option<String>, verify: Verify,
    ) -> Result<Account>;
    /// 换上新的 refresh token，清掉"要重新登录"的记号；服务商和登录名必须和账户的一致。
    pub async fn reauthorize(&self, account: AccountId, grant: OAuthGrant) -> Result<()>;
}

pub struct SignIn { /* 授权 URL；引擎 runtime 上的监听任务 */ }
impl SignIn {
    pub fn url(&self) -> &str;
    /// 等浏览器回调（或粘回的地址）并换好 token，10 分钟没等到是 `SignInTimedOut`。丢掉这个 future
    /// 不停监听、不停正在进行的交换，可以再等。
    pub async fn finish(&self) -> Result<OAuthGrant>;
    /// 用户粘回的地址，代替回调；`state` 照样核对，交给同一个任务（换 token，或带回服务商的拒绝，由
    /// `finish` 交回），监听停掉。回调已经先到的话换的是它的。不是回调地址的（`kind` 为 `invalid`）当场
    /// 报错，什么也不交。
    pub fn paste(&self, redirected: &str) -> Result<()>;
}

/// 不透明，token 不出 core；`Debug` 不打印 token。
pub struct OAuthGrant { /* 服务商、登录名、显示名、refresh token、access token 与过期时间 */ }
impl OAuthGrant {
    pub fn provider(&self) -> OAuthProvider;
    pub fn username(&self) -> &str;
    pub fn name(&self) -> Option<&str>;
    /// 能用来发信的地址，预选的在前；Google 只有登录名，Microsoft 见"发件地址"。可能为空（要用户填）。
    pub fn addresses(&self) -> &[String];
}

/// 配置了 client id 的服务商，前端据此显示登录按钮。
impl MailClient { pub fn oauth_providers(&self) -> Vec<OAuthProvider>; }
```

- 监听和换 token 是引擎 runtime 上的一个任务，`finish` 只是等它的结果，保持门面与执行器无关。丢掉
  `SignIn` 就取消。粘回的 code 也交给这个任务，回调和粘回先到的那个换一次。`finish` 和 `paste` 都取
  `&self`，CLI 一边等 `finish`，一边把标准输入读到的地址交给 `paste`。
- 这个构建没注册的服务商是 `NoOAuthClient`。
- 拿到的 access token 留给接下来的 `add_oauth_account` 用（`Verify::Login` 的登录检查），不再刷新一次。
- 密码账户的 `add_account(new, password, verify)` 不变。
- 测试用：`MailClientBuilder` 加一个隐藏的设置，把各服务商的端点、client id 和服务器预设换成假的。

## 前端

### GUI

登录页整体布局、居中规则、返回按钮、密码表单及常规错误处理见 [GUI / 登录页](gui.md#登录页)；OAuth 特有的交互如下：

```
 (←)                                  ← 只在能返回时有

     (    G  Sign in with Google     )
     (   ⊞  Sign in with Microsoft   )
     (   ⚿  Sign in with password    )
```

- **方式选择与品牌规范**：第一步竖排三个等宽胶囊按钮（Google、Microsoft、密码）。未配置 client id 的服务商不显示（由 `oauth_providers` 控制）；两家都未配置时直接显示密码表单。两家标志资源在 `crates/catmail-gui/assets/brands/`，保持原色、不随应用主题变色：Google 规范禁止单色 "G"，Microsoft 规范禁止改动标志，提交按钮文案统一为 "Sign in"（也是 Google 受限权限审核项）。
- **浏览器授权等待**：点击 Google 或 Microsoft 后调用 `oauth_sign_in`，再通过 nsh 的 `open_url` 打开系统浏览器（Flatpak 下走 portal，待真机确认；本机回调监听复用已有的 `--share=network` 权限）。按钮区域切换为等待态（转圈、提示及 "Open the page again" 重开按钮）。点击返回或离开登录页会取消等待任务并丢弃 `SignIn`，从而停止本机监听。拿到 `OAuthGrant` 后直接以 `Verify::Login` 添加账户（此步不可取消），显示名取自 id token 的 `name`；若失败则退回三按钮页并在上方显示原因。
- **Microsoft 发件地址选择**：`addresses()` 返回多个候选时插入选地址一步（单选列表默认预选第一项，附带 "Another address" 输入框）；只有一个候选时跳过此步；无可用候选时仅展示输入框并说明原因。输入地址须包含 `@`。点击返回会丢弃已换得的 `OAuthGrant`。
- **状态与任务归属**：步骤状态保存在 `catmail_frontend::login::SignInPage`（`Step`：选择、浏览器、选地址、添加中、密码表单），GUI 负责渲染和发请求。由于 `OAuthGrant` 不出 core 且不可克隆，grant 与异步任务都留在页面或对话框的 owner 作用域下：离开页面或关闭重登对话框即终止等待任务（不能挂在会随步骤切换销毁的按钮上）。
- **重新登录（Sign in again）**：同步或发信任一侧先遇到 `needs_sign_in()` 时，侧栏底部的 `catmail_frontend::mailbox::connection_note` 返回 `Remedy` 并显示 "Sign in again" 按钮。点击后弹出对话框并立即调用 `oauth_sign_in_again` 打开浏览器，成功后调用 `reauthorize` 并关窗，不经选地址步骤；失败则留在对话框内报错供重试或 Cancel。
- **设置与身份**：Settings › Accounts 中，OAuth 账户副标题显示 "Signed in with Google / Microsoft"（不提供服务器与密码编辑），删除确认文案提示删除的是 "sign-in" 而非 "password"。额外添加的发件身份（"another sending address"）仍只支持密码。

### CLI

基础选项与登录错误提示约定见 [CLI / 添加账户与发件身份](cli.md#添加账户与发件身份) 及[登录出错时的提示](cli.md#登录出错时的提示)；OAuth 特有行为如下：

- **添加账户**：`catmail account add --oauth microsoft|google [--email <地址>] [--no-verify]` 与 `--password-stdin`、服务器参数及 `--name` 互斥（由 clap 拦截）。`--email` 同时用作 `login_hint`（支持别名登录）。命令向 stderr 打印授权 URL 并尝试调用系统命令打开浏览器（macOS 用 `open`、Windows 用 `explorer`、其他平台用 `xdg-open`，不用会把 `&` 截断的 `cmd /c start`）。
- **无浏览器与地址粘贴**：独立线程从 stdin 逐行读取并送入通道，与 `finish` 并发：空行跳过，收到合法回调地址则交给 `paste`，格式不对则提示继续等待；浏览器回调先到则停止读取回调，后续若需选地址继续复用该通道；stdin 提前结束（如 `</dev/null`）则只等回调。
- **选地址交互**：未传 `--email` 且候选地址不止一个时，若 stdin 是终端就在 stderr 列出选项（支持输入序号、回车选第一项或手动输入地址）；非终端直接取预选地址并提示可用 `--email` 指定。一个候选都没有时，终端下要求用户输入，否则报错并要求传 `--email`。
- **重新登录与输出格式**：`catmail account reauth <账户>` 复用同样流程（`oauth_sign_in_again`，不选地址），`--json` 下成功时不输出内容；当错误 `kind` 为 `reauthorize` 时，`output::reauth_hint` 在各命令错误中提示运行此命令。`--json` 账户对象补充 `auth` 字段（`"password"` | `"microsoft"` | `"google"`，只增字段、不改结构版本），`account list` 新增 `AUTH` 列，错误 `kind` 新增 `"reauthorize"`。

### MCP

工具集不变。错误 `kind` 新增 `"reauthorize"`，并提示必须在应用或 CLI 中完成重新登录，agent 无法自行处理。

## 测试

- **proto**：XOAUTH2 编码；假 IMAP 服务器的 `AUTH=XOAUTH2` 接受、拒绝，含 Gmail 式的 `+ json` 挑战（客户端
  回空行）和 Exchange 式的直接 NO；SMTP 的 235、535、先 334 再 535；解析粘回的地址（`state` 不对、带
  `error`）。
- **testkit**：假 IMAP / SMTP 服务器接受配置好的 bearer token；一个假的 token 端点：返回 token、
  `invalid_grant`、轮换后的 refresh token、慢响应，并核对 Google 那份要带的 `client_secret`。授权页不模拟，
  测试直接带 `code` 和 `state` 请求回调地址。
- **core**（两家各跑一遍，只差表里的常量）：
  - 多个连接同时要 token 只刷新一次；
  - 缓存的 token 被拒 → 刷新 → 重试成功；刚刷新的还被拒 → `AuthFailed`；
  - `invalid_grant` → `Reauthorize`，之后不再请求 token 端点，`reauthorize` 后恢复；
  - 轮换的 refresh token 写回 keyring；删除账户删掉 keyring 条目；
  - 回调的 `state` 不对被拒、超时、取消。
- **GUI**（`crates/catmail-gui/src/tests/sign_in.rs`）：headless 测试走一遍登录页的几条路：密码进表单再 Back
  回来、等浏览器时 Cancel、Google 登录后加上账户并同步；Microsoft 找到两个地址时报"另填"为空、再选第二个；
  登录失效（token 端点回 `invalid_grant`）后侧栏出现 "Sign in again"，重新登录后消失。端点指向假的，nsh 的
  headless 记下 `open_url` 的地址，测试拿它去假 token 端点批准、请求回调。都没配置时直接是密码表单，由
  `SignInPage` 的单元测试覆盖（构建总带着 Microsoft 的 client id，GUI 测试里去不掉）。
- **真实账户**：发布前手动检查 Outlook.com、一个 Microsoft 365 租户、Gmail 个人账户（用测试状态的 client）、
  一个 Workspace 账户，不进 CI。

## 发布

项目已发布 `0.1.0` 并在持续迭代。目前已验证项与仍待完成的发布审核项如下：

- **已实测**：Outlook.com 个人账户和 Gmail 个人账户的授权、IMAP / SMTP XOAUTH2、token 刷新、发信与拒收处理均已实测通过；CLI 添加、同步与重新登录也在 Outlook.com 上验证过。
- **待实测账户与环境**：Microsoft 365 工作 / 学校账户、Google Workspace 账户的完整流程（添加、同步、发信、重新登录），以及 Windows 凭据管理器实存与 Flatpak 下 `open_url` 行为。
- **Microsoft**：完成 Entra 发布者验证，避免多数 Microsoft 365 租户要求管理员同意（见[应用注册 / Microsoft](#microsoft)）。
- **Google**：完成受限权限审核（含首页与隐私政策、用途说明、含 MCP 的演示视频，并按年度安全评估要求准备；见[应用注册 / Google](#google)）。审核通过前，已发布安装包里的 Google 登录仅对测试用户有效，且 refresh token 7 天后失效。

## 待定

- **密码账户改用 OAuth**：已经用应用专用密码添加的 Gmail 账户，能否就地换成 OAuth 而不删了重加（不用重新
  同步）。`reauthorize` 放宽到"服务器是这家的预设、登录名一致"的密码账户就能做到，第一版先不做。
- **以别的地址发信**：经同一个 OAuth 登录、以别名（Gmail 的"发送邮件为"、Microsoft 的代理发送）发信，需要
  身份能声明"用账户的登录"。第一版不做。
- **共享邮箱**：Microsoft 的 XOAUTH2 `user=` 填共享邮箱、token 是本人的，第一版不做。
