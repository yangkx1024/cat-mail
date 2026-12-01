# Microsoft 账户的 OAuth 登录

[← 架构](../architecture.md)

> 状态：设计，尚未实现（#433）。实现之前先做第 0 步的实测，结论可能改动下面带"待实测"的地方。

用 OAuth 2.0 登录 Microsoft 账户，IMAP 和 SMTP 都走 SASL XOAUTH2。覆盖 Outlook.com（含 Hotmail、Live）
个人账户和 Microsoft 365 工作 / 学校账户。

## 范围与理由

2026-10-23 决定不做 OAuth2（`.agents/note/remove-oauth2-extension-points-2026-10-23.md`）。这里只推翻
Microsoft 那一半：

- **Outlook.com 只接受 OAuth**：个人账户的 IMAP / SMTP 早已关掉密码登录，没有应用专用密码可用。
- **Microsoft 365 的密码登录也要没了**：Exchange Online 的 SMTP AUTH 基本认证 2026 年 12 月底起默认关闭，
  2027 年下半年公布彻底移除的日期（消息中心 MC786329，2026-01 修订）。IMAP 的基本认证早已关闭。
- **门槛低**：Microsoft 不像 Google 那样对读写邮件的权限要求第三方安全评估。

Gmail 那一半的理由仍然成立（`https://mail.google.com/` 是受限权限，公开发布要过审核和每年一次的 CASA
评估；应用专用密码可用），继续只支持密码。

不做：

- Graph API / EWS：同步、发信全部仍是 IMAP / SMTP，只换登录方式。
- 主权云（GCC High、世纪互联），它们的登录端点和服务器都不同。
- 应用级访问（client credentials、`IMAP.AccessAsApp`），那是给服务端程序的。
- 共享邮箱、以别的地址发信的身份经同一个 Microsoft 登录发出（见[待定](#待定)）。

不为别的服务商预留抽象：只有 Microsoft 一家，类型和函数就直接叫 Microsoft。真要加第二家时再从两个
实例里提取共性，避免重蹈当初只有一个变体的 `AuthKind` 的覆辙。

## 应用注册

在 Microsoft Entra 注册一个公共客户端（没有 client secret）：

| 项 | 值 |
|---|---|
| 支持的账户类型 | 任何组织目录中的账户和个人 Microsoft 账户（`AzureADandPersonalMicrosoftAccount`），端点用 `/common` |
| 平台 | 移动和桌面应用程序，重定向 URI `http://127.0.0.1`（在清单里写；本机回环地址匹配时忽略端口） |
| 允许公共客户端流 | 是（设备码要用） |
| 委托权限 | Office 365 Exchange Online 的 `IMAP.AccessAsUser.All`、`SMTP.Send`；`offline_access`、`openid`、`profile` |

- **client id 编进 `catmail-core`**：一个常量，构建时可用环境变量 `CATMAIL_MICROSOFT_CLIENT_ID`
  （`option_env!`）换掉，自己从源码编译的人可以用自己的注册。公共客户端的 id 不是秘密。
- **发布者验证**：很多 Microsoft 365 租户只允许用户自己同意已验证发布者的应用，否则要管理员同意。发布前做
  发布者验证（要有 Microsoft AI Cloud Partner Program 账号）。个人账户不受影响。这是发布前的人工事项，
  不阻塞开发。
- 用 `127.0.0.1` 而不是 `localhost`：浏览器可能先把 `localhost` 解析成 `::1`，而 Entra 不支持 IPv6 回环。

## 登录流程

一次授权换来一组 token：access token（约一小时过期）、refresh token（长期，用一次可能换一个新的）、
id token（只用来读登录名和显示名）。IMAP 和 SMTP 的权限属于同一个资源（`outlook.office.com`），一个
access token 两边都能用。

### 授权码 + PKCE + 本机回调

GUI 和 CLI 默认都用这个。

1. core 在 `127.0.0.1` 的随机端口上监听，生成 `state` 和 PKCE 的 `code_verifier`（S256）。
2. 拼出授权 URL：`https://login.microsoftonline.com/common/oauth2/v2.0/authorize`，带 `client_id`、
   `response_type=code`、`redirect_uri=http://127.0.0.1:<端口>/`、`scope`、`state`、`code_challenge`、
   `code_challenge_method=S256`，`prompt=select_account`（已登录多个账户时让用户选），重新授权时加
   `login_hint`。
3. 前端在系统浏览器里打开它。不用内嵌 web view：密码管理器、硬件密钥、已登录的会话都在用户的浏览器里，
   也是 RFC 8252 的建议。
4. 监听器一个个接连接，`state` 不对的回 400 继续等；对的读出 `code` 或 `error`，回一个"可以关掉这个页面了"
   的小页面，然后关掉监听。10 分钟没等到算超时；前端取消就是丢掉等待的 future。只是读一行请求、回一个
   页面，手写即可，不为它给 core 加 HTTP 服务端的依赖。
5. 向 token 端点 POST `grant_type=authorization_code`，带 `code_verifier`。
6. 从 id token 读 `preferred_username`（IMAP / SMTP 的用户名）和 `name`（第一个身份的显示名）。只解开 JWT 的
   载荷、不验签名：它是经 TLS 直接从 token 端点拿到的（OIDC Core 3.1.3.7 允许以此代替验签）。

### 设备码

给没有浏览器的机器（跑 `catmail serve` 的服务器）。POST `/devicecode` 拿到 `user_code` 和
`verification_uri`，显示给用户，在别的设备上输入；按返回的 `interval` 轮询 token 端点，处理
`authorization_pending`、`slow_down`、`expired_token`、`authorization_declined`。有的租户用条件访问
禁掉了设备码，那时把服务器的错误原样告诉用户。

### 刷新

POST `grant_type=refresh_token`，同样的 scope。返回里有新的 refresh token 就先写回 keyring，再用 access
token。

## 凭据与存储

- **`accounts.auth`**：新列 `TEXT NOT NULL DEFAULT 'password'`，取值 `password` | `microsoft`。还没发布，
  直接改 `0001_init.sql`。Rust 侧 `catmail_types::AccountAuth { Password, Microsoft }`，`Account` 加
  `auth` 字段。
- **keyring 里只存 refresh token**，在账户现有的 `secret_key` 下（`SecretStore` 是字符串 KV，不用改）。
  access token 只在内存里，引擎每次启动多一次刷新。理由：
  - 不用每小时写一次 keyring；
  - Windows 凭据管理器单条上限 2560 字节，`keyring` 按 UTF-16 存，只剩约 1280 个字符，access token
    常常超过。refresh token 的长度待实测；超了就分几条存（`<key>`、`<key>.1`……），按实测结果决定。
- **发件身份**：账户自带的那个身份 `secret_key` 为 NULL，本来就表示"用账户的登录"，对 Microsoft 账户就是
  用账户的 token，不用改。账户之后加的别的身份（如 Resend）照旧用自己的密码。
- **`catmail_proto::Credentials`** 改成 `{ username, secret: Secret }`，
  `enum Secret { Password(SecretString), Bearer(SecretString) }`。这是协议层"用什么登录"，与服务商无关。
  `connection.rs` 里按（服务器、用户名、密码）合并身份登录的逻辑，换成按 `secret` 比较，语义不变。

## 协议

XOAUTH2 的初始应答：`base64("user=" 用户名 "\x01auth=Bearer " token "\x01\x01")`。

- **IMAP**：`Secret::Bearer` 要求 `AUTH=XOAUTH2`，没有就是 `Unsupported("XOAUTH2")`。现有的
  `Connection::authenticate`（`crates/catmail-proto/src/imap/connection.rs`）发 `AUTHENTICATE XOAUTH2`、
  在第一个 `+` 后回初始应答，够用；不必用 SASL-IR。失败时 Exchange 直接回 tagged NO；有的服务器（Gmail）
  先回一个 `+ <base64 json>`，现有代码对第二个挑战回 `*` 取消，随后的 BAD / NO 同样成为 `AuthFailed`。
  那段 JSON 只记 debug 日志。
- **SMTP**：`AUTH XOAUTH2 <初始应答>`，235 成功。回 334（带错误 JSON 的挑战）就发一个空行，拿到 535。
  4xx 照旧当作暂时失败。
- `535 5.7.139 ... SmtpClientAuthentication is disabled` 这类拒绝，重新登录也解决不了（要管理员给邮箱开
  SMTP AUTH），所以服务器的原文必须显示出来。

## 引擎

### 取凭据

`account_credentials`（`crates/catmail-core/src/engine/connection.rs`）按 `account.auth` 分两路：密码照旧
读 keyring；Microsoft 向引擎的 token 缓存要 access token：离过期还有 5 分钟以上就用缓存，否则刷新。

- 每个账户一把异步锁，同一时刻只刷新一次：连接池的多条连接、同步、发信同时要 token 时只发一个请求。
- keyring 读写照旧放在 `blocking()` 里，HTTP 请求是 async 的，所以取凭据整个是 async 的（它现在已经是）。
- 缓存在内存里，按账户；删除账户、重新授权时清掉。
- 一个数据目录只有一个引擎（锁文件），不会有两个进程同时轮换同一个 refresh token。
- token 端点的 HTTP 请求放在 `catmail-proto` 的新模块 `oauth`（PKCE、授权 URL、换 token、刷新、设备码、
  本机回调监听），端点地址由调用方传入；client id、端点、scope、服务器预设这些 Microsoft 特有的常量放在
  core。现有的 `catmail_proto::http` 刻意只做 GET 远程图片，不混用。

### 登录被拒与重新授权

- **新错误 `Error::Reauthorize`，对应新的 `ErrorKind::Reauthorize`（`"reauthorize"`）**：用户必须重新
  登录才能恢复。token 端点回 `invalid_grant`（refresh token 过期或被吊销、改了密码、撤销了同意）或
  `interaction_required`（要 MFA、条件访问）时产生；keyring 里没有 token 时也是。
- 出现过一次之后，引擎在内存里记下这个账户要重新登录，之后直接返回 `Reauthorize`，不再请求 Microsoft，
  直到重新授权或引擎重启。
- **IMAP / SMTP 拒绝了 Bearer 登录**：access token 来自缓存，就丢掉它、强制刷新、再登录一次；刚刷新过的
  还被拒，才报 `AuthFailed`，带服务器原文（邮箱关了 IMAP、租户关了 SMTP AUTH 之类）。这样 token 提前
  失效不会被当成登录被拒、停 15 分钟（#29 的第 1 点）。
- `AuthFailed` 的文字现在写死了"检查用户名和密码"（`crates/catmail-core/src/error.rs`），要按登录方式
  分开说。
- **重试节奏**：`watch.rs` 对 `Reauthorize` 和 `AuthFailed` 一样等到下一次完整同步，反正它在本地就失败、
  不发请求；`search_slot.rs`、`body/prefetch.rs` 里对 `AuthFailed` 的特殊处理都加上 `Reauthorize`。
- token 端点连不上、5xx、`temporarily_unavailable`：`Network`，照常重试。`invalid_client`、
  `unauthorized_client`（注册出了问题）：`Internal`，带原文。
- `ServerProblem` 加 `needs_sign_in()`，前端据此给出"重新登录"的动作。CLI 的退出码仍是 1（Failed）。

### 保存到已发送

Exchange Online 会把经 SMTP AUTH 发出的信自己存进"已发送邮件"（个人账户和 365 都待实测确认）。
`Identity::server_saves_sent` 的猜测加一条：Microsoft 账户、经账户自己的登录发出的身份算作会存。
用户的设置照旧优先。

## 门面 API

```rust
impl MailClient {
    /// 在本机回环地址上等浏览器回调；返回的 SignIn 带要打开的 URL。
    pub async fn microsoft_sign_in(&self, login_hint: Option<String>) -> Result<SignIn>;
    /// 设备码登录。
    pub async fn microsoft_device_sign_in(&self) -> Result<DeviceSignIn>;
    /// 用一次登录的结果添加账户：服务器用预设，用户名取登录名，地址缺省同登录名。
    pub async fn add_microsoft_account(
        &self, grant: MicrosoftGrant, email: Option<String>, verify: Verify,
    ) -> Result<Account>;
    /// 换上新的 refresh token，清掉"要重新登录"的记号；登录名必须和账户的一致。
    pub async fn reauthorize(&self, account: AccountId, grant: MicrosoftGrant) -> Result<()>;
}

pub struct SignIn { pub url: String, /* 引擎 runtime 上的任务 */ }
impl SignIn { pub async fn finish(self) -> Result<MicrosoftGrant>; }

pub struct DeviceSignIn { pub user_code: String, pub verification_uri: String, pub expires_at: i64, /* … */ }
impl DeviceSignIn { pub async fn finish(self) -> Result<MicrosoftGrant>; }

/// 不透明，token 不出 core；`Debug` 不打印 token。
pub struct MicrosoftGrant { /* 登录名、显示名、refresh token、access token 与过期时间 */ }
impl MicrosoftGrant { pub fn username(&self) -> &str; pub fn name(&self) -> Option<&str>; }
```

- 监听和轮询都跑在引擎的 runtime 上（`Runtime::run`），`finish` 只是等它的句柄，保持门面与执行器无关。
  丢掉 `SignIn` / `DeviceSignIn` 就取消。
- 拿到的 access token 留给接下来的 `add_microsoft_account` 用（`Verify::Login` 的登录检查），不再刷新一次。
- 密码账户的 `add_account(new, password, verify)` 不变。
- **服务器预设**：IMAP `outlook.office365.com:993` TLS；SMTP `smtp.office365.com:587` STARTTLS。
  Microsoft 给个人账户写的是 `smtp-mail.outlook.com`，`smtp.office365.com` 是否也收个人账户的 token
  待实测；不收就按 id token 的 `tid`（个人账户固定是 `9188040d-6c67-4c5b-b112-36a304b66dad`）选。
- 测试用：`MailClientBuilder` 加一个隐藏的设置，把授权、token、设备码端点和服务器预设指向假的。

## 前端

### GUI

- 登录页手填表单上方加 "Sign in with Microsoft"。点了打开浏览器，页面换成等待状态和 Cancel；回来后带
  `Verify::Login` 添加账户，显示名取 id token 的 `name`。
- 侧栏账户的问题 `needs_sign_in()` 时，给出 "Sign in again"，走同一流程，调 `reauthorize`。
- 设置里 Microsoft 账户不显示密码和服务器的编辑项。
- 打开浏览器用 nsh 的 `open_url`（读信区打开链接已经在用）；Flatpak 下它走 portal（待确认），回调监听只要
  已有的 `--share=network`。

### CLI

- `catmail account add --microsoft [--device-code] [--email <地址>] [--no-verify]`：打印授权 URL，并试着用
  系统命令打开浏览器（`open` / `xdg-open` / `start`，不加依赖），然后等回调。和 `--password-stdin`、服务器
  参数互斥。
- `catmail account reauth <账户> [--device-code]`。
- `--json` 的账户输出加回 `auth` 字段（`"password"` | `"microsoft"`），现在它有信息量了；按 cli.md 的
  约定处理结构版本。错误的 `kind` 多一个 `"reauthorize"`。

### MCP

工具不变。错误的 `kind` 多一个 `"reauthorize"`，文字说明要在应用或 CLI 里重新登录，agent 自己解决不了。

## 测试

- **proto**：XOAUTH2 编码；假 IMAP 服务器的 `AUTH=XOAUTH2` 接受、拒绝，含 Gmail 式的 `+ json` 挑战；SMTP 的
  235、535、先 334 再 535。
- **testkit**：假 IMAP / SMTP 服务器接受配置好的 bearer token；一个假的 token 端点：返回 token、
  `invalid_grant`、轮换后的 refresh token、慢响应。授权页不模拟，测试直接带 `code` 和 `state` 请求回调地址。
- **core**：
  - 多个连接同时要 token 只刷新一次；
  - 缓存的 token 被拒 → 刷新 → 重试成功；刚刷新的还被拒 → `AuthFailed`；
  - `invalid_grant` → `Reauthorize`，之后不再请求 token 端点，`reauthorize` 后恢复；
  - 轮换的 refresh token 写回 keyring；删除账户删掉 keyring 条目；
  - 回调的 `state` 不对被拒、超时、取消。
- **GUI**：headless 测试走一遍 "Sign in with Microsoft"（端点指向假的，拦下 `open_url`）和 "Sign in again"。
- **真实账户**：发布前手动检查个人 Outlook.com 和一个 Microsoft 365 租户，不进 CI。

## 实现顺序

0. **实测**：注册应用；在 Windows 上量 refresh token 长度、试 keyring；`smtp.office365.com` 收不收个人账户；
   两种账户是否自动存已发送；IMAP / SMTP 失败时的实际应答；Flatpak 里 `open_url` 能否打开浏览器。
1. **types / store / proto**：`accounts.auth`、`Secret::Bearer`、IMAP 和 SMTP 的 XOAUTH2，带测试。
2. **core**：`catmail_proto::oauth`、token 缓存与刷新、`Reauthorize`、门面、已发送的猜测。
3. **CLI**：`account add --microsoft`、`account reauth`、JSON。
4. **GUI**：登录页、重新登录、设置。
5. **文档**：README 的登录范围、`architecture.md`、`protocol.md` 的认证、`storage.md` 的凭据、
   `sending.md` 的已发送、`cli.md`、`gui.md`；这份文档改成现状描述。

## 待定

- **地址和登录名不一致**：Microsoft 365 的登录名（UPN）可能不是邮箱的主地址。XOAUTH2 用登录名，From 用地址，
  模型里本来就分开；GUI 默认地址等于登录名，要不要让用户改、在哪改，做 GUI 时再定。
- **以别的地址发信**：经同一个 Microsoft 登录、以别名或"代理发送"的地址发信，需要身份能声明"用账户的
  登录"。第一版不做。
- **共享邮箱**：XOAUTH2 的 `user=` 填共享邮箱、token 是本人的，第一版不做。
