# OAuth 登录（Microsoft 与 Google）

[← 架构](../architecture.md)

> 状态：已实现（#433）：types / store / proto（#435、#436）、core（#438、#439）、CLI（#440）、GUI（#441）。
> Outlook.com 和 Gmail 个人账户上实测过授权、IMAP 和 SMTP 的 XOAUTH2、刷新、发信、被拒时的应答（2026-12-01），
> CLI 的添加、同步、重新登录也在 Outlook.com 上试过。还没实测：Microsoft 365 工作 / 学校账户（token 长度、
> 自动存已发送、Message-ID、`proxyAddresses`）、Windows keyring 实存、Flatpak 里的 `open_url`；文中标"待实测"
> 的地方还可能改。发布前还要做的见[发布](#发布)。

用 OAuth 2.0 登录 Microsoft 和 Google 账户，IMAP 和 SMTP 都走 SASL XOAUTH2。覆盖 Outlook.com（含
Hotmail、Live）个人账户、Microsoft 365 工作 / 学校账户、Gmail 个人账户和 Google Workspace 账户。登录之后
同步、发信全部照旧，只换登录方式。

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

- `https://mail.google.com/` 是**受限权限**，IMAP / SMTP 只能用它，所以必须过受限权限审核：首页和隐私政策
  放在已验证的域名下、说明用途、提交演示视频。
- **年度安全评估（CASA）**：按 2026-12 时 Google 的帮助页面（Restricted Scopes、Security Assessment、验证 FAQ），
  申请受限权限的应用每年都要评估，没有"数据只在本机"或桌面应用的豁免（以前写的"只限能从第三方服务器访问数据
  的应用"，现在的页面里找不到）。等级按数据的敏感度、用户数和 Google 内部的风险指标定，Tier 2 可以自己扫描。
  按要评估来准备，以 Google Trust and Safety 联系时的结论为准。
- **MCP**：Google Workspace User Data and Developer Policy 把 MCP 写进了适用范围，要求用户确认 agent 的工具调用
  （"granularly require users to confirm the MCP, tool, skill, or other agentic behavior invocation"，没说是每次
  调用还是一次），并要求防提示注入（Model Armor 或别的防护）。Limited Use 只允许为界面上显著可见、经用户同意的
  功能向第三方传输数据。
  - 立场：MCP 对经 Google 登录的账户同样开放，不另设限制。邮件是用户自己的，同步到本机后交给哪个 agent 由用户
    决定；MCP 默认关闭，令牌由用户创建，按层级和账户限定，发信在 agent 的客户端里逐封确认（`send_unasked`
    要用户专门创建），正文作为数据而不是指令交给 agent（见 [MCP / 不可信的内容](mcp.md#不可信的内容)）。
    这对应 Limited Use 里"用户发起、经用户同意"的传输。
  - 审核时如实说明并在演示视频里展示（创建令牌、选层级和账户、发信确认），网站的隐私政策写的也是这一套。
    Google 若要求读信等调用也逐次确认，再只对 Google 账户加上，不预先做。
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

XOAUTH2 用登录名，From 用地址，模型里本来就分开；Microsoft 账户的两者可能不同。Microsoft 365 的登录名
（UPN）可能不是邮箱的主地址；个人账户的登录名可以是别家的地址（如 Gmail 地址），这时 `preferred_username`
就是它。实测（个人账户，登录名是 Gmail 地址）：From 写登录名 Exchange 照发，但签名的域名（outlook.com）
和 From 的域名对不上，Gmail 显示"通过 outlook.com"并放进了垃圾邮件。改用账户自己的 outlook.com 别名发，
SPF、DKIM、DMARC 都是 PASS（实测）；这个从没发过信的地址在 Gmail 那里照样先进了垃圾邮件，理由是内容像
垃圾邮件，那是收件方对新发件人的判断，和发法无关。所以 From 不能总等于登录名。

做法：登录时从两处收集账户能用的地址，合成候选，**不止一个就让用户选**，只有一个就直接用。两处都是尽力
而为，任何一处失败都只是少一些候选，登录本身不因此失败。

- **Graph**：授权时多要 `https://graph.microsoft.com/User.Read`，和收发信的权限一次同意。换 token 时一次只能
  要一个服务的权限（两家混在一起是 `AADSTS70011`，实测），所以授权码换的仍是收发信的 token，再用 refresh
  token 换一个 Graph 的 token，读完就丢。之后的刷新不碰 Graph。这次换来的 refresh token 若被换掉，留下的是
  新的。个人账户还是工作账户看 id token 的 `tid`：个人账户的租户是固定的
  `9188040d-6c67-4c5b-b112-36a304b66dad`。
  - 个人账户：v1.0 的 `/me` 只给登录名，`$select` 别的字段也不返回（实测）；只有 beta 的
    `/me/profile/emails` 列出账户的全部别名（别家地址、自定义域名、用户起的 outlook.com 地址、系统生成的
    `outlook_<id>@outlook.com`），不标哪个是主地址（实测）。beta 随时可能变，所以只当补充。
  - 工作 / 学校账户：v1.0 `/me` 的 `mail` 和 `proxyAddresses` 里的 `smtp:` 项，`SMTP:` 大写的是主地址（待
    实测）。
- **已发送**：拿到 token 后用 IMAP 登录一次，读带 `\Sent` 标记的文件夹里最近 50 封信的 `From`
  （`BODY.PEEK[HEADER.FIELDS (FROM)]`，不改已读状态）。用户在 Outlook 网页版或 App 里发过信，这里就是他
  实际在用的地址。不要额外权限、接口稳定；新账户这里是空的。
- **过滤**：个人账户只留微软自家域名（outlook.com、hotmail.*、live.*、msn.com 等，按域名的第一段认）的地址，别的经 Exchange
  发出会像上面那样进垃圾邮件，也顺带滤掉了以前用错的地址从"已发送"里带来的候选。工作账户读到了
  `proxyAddresses` 就只留其中的，读不到就不滤。
- **预选**：已发送里最近用过的；没有就登录名（在候选里的话）；再没有就主地址（知道的话）或第一个。另有一项
  "其他"让用户自己填。
- **一个都没有**：登录名是微软自家域名就用它，否则让用户填，并说明用登录名发信会进垃圾邮件。
- 选定的地址是第一个身份的地址，以后在身份设置里照样能改。
- 实现：`catmail_proto::graph`（`Graph::me`、`Graph::profile_emails`），`catmail-core/src/oauth/addresses.rs`
  （两处并行读，各给 20 秒；换 Graph 的 token 不计时，免得换掉的 refresh token 半路丢了，换 token 是
  `OAuthGrant` 自己的事，换掉的 refresh token 当场换上；合成候选的纯函数）。只在添加账户的登录
  （`oauth_sign_in`）里、换完 token 之后做；重新登录（`oauth_sign_in_again`）不找。已发送和发信存副本的找法
  一样（`send::find_sent`），只取最近 50 封的 From（先按序号取 UID，再只取 From）。服务商找不找由
  `OAuthSetup::graph` 一处决定。测试：它指到 testkit 的 `FakeGraph`。

## 凭据与存储

- **`accounts.auth`**：新列 `TEXT NOT NULL DEFAULT 'password'`，取值 `password` | `microsoft` | `google`。
  还没发布，直接改 `0001_init.sql`。Rust 侧 `catmail_types::AccountAuth { Password, OAuth(OAuthProvider) }`，
  `Account` 加 `auth` 字段。
- **keyring 里只存 refresh token**，在账户现有的 `secret_key` 下（`SecretStore` 是字符串 KV，不用改）。
  access token 只在内存里，引擎每次启动多一次刷新。理由：
  - 不用每小时写一次 keyring；
  - Windows 凭据管理器单条上限 2560 字节，`keyring` 按 UTF-16 存，只剩约 1280 个字符，Microsoft 的 access
    token 常常超过（个人账户实测 1420 个字符）。refresh token 短得多：Microsoft 个人账户实测 481 个字符，
    Google 127 个字符（access token 253），一条放得下。工作 / 学校账户的还没量；真超了再分几条存（`<key>`、`<key>.1`……）。
- **发件身份**：账户自带的那个身份 `secret_key` 为 NULL，本来就表示"用账户的登录"，对 OAuth 账户就是用账户
  的 token，不用改。账户之后加的别的身份（如 Resend）照旧用自己的密码。
- **`catmail_proto::Credentials`** 改成 `{ username, secret: Secret }`，
  `enum Secret { Password(SecretString), Bearer(SecretString) }`。这是协议层"用什么登录"，与服务商无关。
  `connection.rs` 里按（服务器、用户名、密码）合并身份登录的逻辑，换成按 `secret` 比较，语义不变。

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
- token 端点的 HTTP 请求放在 `catmail-proto` 的模块 `oauth`，端点和参数由调用方传入（`Registration`），
  各服务商的常量放在 core。现有的 `catmail_proto::http` 刻意只做 GET 远程图片，不混用。
  - `Authorization`：一次登录。生成 `state` 和 PKCE 的 verifier（32 个随机字节），拼授权 URL（调用方的额外
    参数排在标准参数后面）；`code_from` 从回调或粘回的地址里取 code，`state` 不对或没有 code 都是
    `NotTheAnswer`，带 `error` 的是 `Declined`；`exchange` 换 token，`scope` 可选（Microsoft 要说明这个
    token 给哪个服务）。
  - `Loopback`：`127.0.0.1` 随机端口上的监听。同时读多个连接，浏览器预先开着却不发请求的连接 10 秒后
    丢掉，不挡别的；不是答复的请求（favicon、旧标签页）回 400 接着等。不设总时限，调用方自己加，丢掉
    future 就是取消。
  - `TokenClient`：POST 表单，不跟随重定向，答复限 256 KiB。答复里有 OAuth `error` 的是 `Refused`，原样
    带上；`needs_sign_in()` 认 `invalid_grant`、`interaction_required`、`login_required`、
    `consent_required`。id token 只解载荷（`IdToken::claim`）。

### 登录被拒与重新授权

- **新错误 `Error::Reauthorize`，对应新的 `ErrorKind::Reauthorize`（`"reauthorize"`）**：用户必须重新登录
  才能恢复。token 端点回 `invalid_grant` 或 `interaction_required` 时产生，keyring 里没有 token 时也是。
  `invalid_grant` 的原因两家都很多：用户撤销了授权、改了密码（Google 对 Gmail 权限会吊销）、太久没用、
  Google 测试状态下的 7 天期限、Microsoft 要 MFA 或条件访问，处理都一样。
- 出现过一次之后，引擎在内存里记下这个账户要重新登录，之后直接返回 `Reauthorize`，不再请求 token 端点，
  直到重新授权或引擎重启。
- **IMAP / SMTP 拒绝了 Bearer 登录**：access token 来自缓存，就丢掉它、强制刷新、再登录一次；刚刷新过的
  还被拒，才报 `SignInRejected`（`kind` 仍是 `auth`），带服务器原文（邮箱关了 IMAP、租户关了 SMTP AUTH、
  Workspace 管理员禁了这个应用之类）。这样 token 提前失效不会被当成登录被拒、停 15 分钟（#29 的第 1 点）。
  添加账户时用的是刚换来的 token，被拒直接是 `SignInRejected`。
- `AuthFailed` 的文字写死了"检查用户名和密码"，只给密码账户；OAuth 账户的是 `SignInRejected`，说 IMAP 或
  SMTP 可能被关了。
- **重试节奏**：`watch.rs` 对 `Reauthorize` 和 `AuthFailed` 一样等到下一次完整同步，反正它在本地就失败、
  不发请求；`search_slot.rs`、`body/prefetch.rs` 里对 `AuthFailed` 的特殊处理都加上 `Reauthorize`。
- token 端点连不上、5xx（不论 body 里带不带 OAuth 错误码，如 `server_error`）、`temporarily_unavailable`：
  `Network`，照常重试。`invalid_client`、`unauthorized_client`（注册出了问题）：`Internal`，带原文。
- `ServerProblem` 加 `needs_sign_in()`，前端据此给出"重新登录"的动作；`login_rejected()` 对 `Reauthorize`
  也成立，后台同步、搜索、预取都按登录被拒等着。CLI 的退出码仍是 1（Failed）。
- `reauthorize` 之后（`Engine::signed_in_again`）清掉账户状态里登录被拒的记录，把发件箱里用账户登录的条目
  提前到现在，再叫醒后台同步和发件箱：所有待存进已发送的（存走账户的 IMAP 登录），和没有自己密码的身份的
  待发信；结果不明的照旧等用户。有自己 SMTP 密码的身份没有重新登录，它们的发送记录和推迟都不动。
- 删除账户时拿着 token 缓存的锁删 keyring。写 refresh token（刷新时轮换的、重新登录换来的）时，锁交给写入
  本身（`store_refresh` 把锁移进阻塞的写入，写完才还）：调用方不管被怎样丢掉，锁都等写完才放，删除不会
  先删、再被写回来。
- 刷新在自己的任务里跑，调用方在 token 端点答复前被丢掉，也不丢服务商换出来的 refresh token；新的 token
  先放进缓存再写 keyring。删除不等 token 端点：还在请求时账户被删，请求就停。

### 保存到已发送

Exchange Online 会把经 SMTP AUTH 发出的信自己存进"已发送邮件"（个人账户实测会，存进带 `\Sent` 标记的
`Sent`；365 待实测），Gmail 也会。这是服务商的事实，记在常量表里（`Provider::saves_sent`），添加 OAuth 账户时
写进 `accounts.server_saves_sent`。`Identity::server_saves_sent` 的猜测是"`gmail_server` 或
`server_saves_sent`，且身份经账户自己的登录、同一个域的 SMTP 发出"，不认具体服务商；Gmail 账户在连上之前
就已知会存。用户的设置照旧优先。

Outlook.com 会换掉经 SMTP 发出的信的 Message-ID（换成 `<…@….prod.exchangelabs.com>`），收件人看到的和
它存进已发送的是同一个新的（个人账户实测；365 待实测）。会话照样接得上：同步下来的副本和对方回信引用的
是同一个。按 Message-ID 在 Sent 里找副本（见 sending.md）只在 cat-mail 自己 APPEND 时才做，这里跳过了；
用户把它改成"不会存"时，cat-mail 存的那份带原来的 Message-ID，和服务器的那份是两份。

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

登录页（`crates/catmail-gui/src/windows/login.rs`，没有账户时代替主窗口，也从 Settings › Accounts 的
"Add account" 打开）分两步：先选登录方式，再登录。

```
 (←)                                  ← 只在能返回时有

     (    G  Sign in with Google     )
     (   ⊞  Sign in with Microsoft   )
     (   ⚿  Sign in with password    )
```

- **居中，没有 Cancel / Back 按钮**：内容在窗口里水平、垂直居中（太高时滚动），没有标题，说明、错误和主按钮居中，
  表单的字段仍左对齐；密码表单的 Sign in 和字段一样宽。按钮是胶囊形，和表单按钮一样，图标和文字一起居中；密码按钮是钥匙图标。两家的标志保持
  彩色：Google 的规范明确不许用单色的 "G"，Microsoft 的规范不许改动标志。退出方式是左上角的返回图标（macOS 上
  在红绿灯后面）：后面几步回到上一步；第一步从设置打开时回到邮箱，没有账户时不显示（窗口有系统的关闭按钮）。

- **第一步是三个一样宽的按钮，竖排**：Google、Microsoft、密码。不配置 client id 的服务商不显示
  （`oauth_providers`）；两家都没有时跳过这一步，直接是密码表单，和现在一样。
- 用词跟现有的提交按钮 "Sign in" 一致，也是两家品牌规范里的写法。Google 和 Microsoft 的按钮带各自的标志，
  按它们的品牌规范画（Google 的受限权限审核也会看）。
- **点 Google / Microsoft**：`oauth_sign_in` 后用 nsh 的 `open_url` 打开浏览器，按钮换成等待状态：转圈、一句
  "在浏览器里登录"和 "Open the page again"（标签页关错了时再打开同一个地址）。左上角的返回回到三个按钮，
  同时取消等待的任务，丢掉 `SignIn`，监听随之停掉；离开登录页也一样。回来后带 `Verify::Login` 添加账户（转圈，
  "Signing in to the mail servers…"），显示名取 id token 的 `name`。失败（浏览器打不开、服务商拒绝、登录检查
  不过）都回到三个按钮，原因显示在按钮上方，按钮照旧可点。添加账户这一步不能取消，和密码表单一样。
- **发件地址**：`addresses()` 不止一个时，回来后先多一步，单选列出它们（预选第一个）加"Another address"和输入框
  （在输入框里打字就选中它），Continue 后再添加账户；只有一个就跳过这步；一个都没有就只有输入框，并说明原因。
  另填的地址要带 `@`，否则提示。返回回到三个按钮，丢掉换来的 grant。
- **点 "Sign in with password"**：换成现有的 IMAP / SMTP 表单，不改它的字段；返回回到第一步，提交时不可按。
- 页面状态在 `catmail_frontend::login::SignInPage`（`Step`：选择、浏览器、选地址、添加中、密码表单），GUI 只画
  当前一步，并跑它要的请求；grant 和正在跑的任务留在 GUI（grant 不出 core、不能克隆）。任务跑在登录页的 owner
  下：离开登录页就停（core 不再等浏览器），而一步里的按钮会随它切换的那一步一起消失，不能当 owner。重新登录的
  对话框同理，任务属于对话框，关掉就停。
- 另加一个发件身份的表单（"another sending address"）不变，只有密码。
- 侧栏底部的连接说明是"Sign in to … again"时，旁边多一个 "Sign in again" 按钮：
  `catmail_frontend::mailbox::connection_note` 交回说明和用户能做的事（`Remedy`：重新登录这个账户，或重新输入
  谁的密码，见 [GUI / 登录页](gui.md#登录页)），两者出自同一次选择。同步或发信
  （账户自己的地址经它的登录发信）哪一边先发现登录失效（`needs_sign_in()`）都算：IMAP 的连接还开着时，先撞上的
  可能是发信。它打开一个对话框，立即
  `oauth_sign_in_again` 并打开浏览器，等待状态同上，回来后调 `reauthorize`，关掉对话框；失败时说明原因，
  "Sign in" 再试一次，Cancel 停止等待。没有选地址那一步。
- 设置里账户地址下面一行，密码账户是 IMAP 服务器，OAuth 账户是 "Signed in with Google / Microsoft"；删除
  账户的确认说删掉的是"sign-in"而不是"password"。本来就没有密码和服务器的编辑项。
- 按钮上的两家标志在 `crates/catmail-gui/assets/brands/`，按两家的品牌规范原样画（自带颜色，不随主题）。
- 打开浏览器用 nsh 的 `open_url`（读信区打开链接已经在用）；Flatpak 下它走 portal（待确认），回调监听只要
  已有的 `--share=network`。

### CLI

- `catmail account add --oauth microsoft|google [--email <地址>] [--no-verify]`：在 stderr 打印授权 URL，试着用
  系统命令打开浏览器（macOS `open`、Windows `explorer`、其他 `xdg-open`，不加依赖；不用 `cmd /c start`，它会把
  URL 里的 `&` 当成自己的），然后等回调或粘回的地址。和 `--password-stdin`、服务器参数、`--name` 互斥（clap
  当场报错）。`--email` 同时当 `login_hint`（别名也能登录）。
- 标准输入一行行地由单独的线程读进通道：等 `finish` 的同时，读到的行交给 `paste`，空行跳过，`paste` 不收的
  （不是回调地址）提示后接着读；回调先到就不再读，后面选地址时接着从同一个通道读。标准输入读完（如
  `</dev/null`）就只等回调。
- 没给 `--email` 且候选地址不止一个时，标准输入是终端就在 stderr 列出来，输入序号、直接回车（第一个）或另一个
  地址；不是终端时取预选的，并在 stderr 提示可以用 `--email` 指定。一个候选都没有：终端里要用户输入，否则报错
  让用 `--email`。
- `catmail account reauth <账户>`，同样的流程（`oauth_sign_in_again`，不选地址），成功后 `--json` 下不输出。
  错误的 `kind` 是 `reauthorize` 时提示这条命令：`sync` 的账户错误、`watch` 的同步状态、发信卡在发件箱、
  其他命令的错误（不知道账户时写 `<account>`），都用 `output::reauth_hint`。
- `--json` 的账户输出加回 `auth` 字段（`"password"` | `"microsoft"` | `"google"`），现在它有信息量了；只加字段，
  结构版本不变。`account list` 的表格多一列 AUTH。错误的 `kind` 多一个 `"reauthorize"`。

### MCP

工具不变。错误的 `kind` 多一个 `"reauthorize"`，文字说明要在应用或 CLI 里重新登录，agent 自己解决不了。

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

- **Microsoft**：Entra 的发布者验证，不然很多 Microsoft 365 租户要管理员同意（见[应用注册 / Microsoft](#microsoft)）。
- **Google**：受限权限审核（首页和隐私政策、用途说明、演示视频，含 MCP；年度安全评估按要做准备，见
  [应用注册 / Google](#google)）。通过前发布的包里 Google 登录只对测试用户有效，refresh token 7 天失效。
- 发布前用真实的 Outlook.com、Microsoft 365、Gmail、Workspace 账户各走一遍：添加、同步、发信、重新登录。

## 待定

- **密码账户改用 OAuth**：已经用应用专用密码添加的 Gmail 账户，能否就地换成 OAuth 而不删了重加（不用重新
  同步）。`reauthorize` 放宽到"服务器是这家的预设、登录名一致"的密码账户就能做到，第一版先不做。
- **以别的地址发信**：经同一个 OAuth 登录、以别名（Gmail 的"发送邮件为"、Microsoft 的代理发送）发信，需要
  身份能声明"用账户的登录"。第一版不做。
- **共享邮箱**：Microsoft 的 XOAUTH2 `user=` 填共享邮箱、token 是本人的，第一版不做。
