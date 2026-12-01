# 引擎里的 OAuth 账户

- 日期：2026-12-01
- 类型：功能（OAuth 登录的第 2 步前半，#433）

## 背景

协议层的授权、换 token、刷新已经有了（#436），引擎还不认 OAuth 账户：取凭据只会读 keyring 里的密码，门面
也没有登录的入口。第 2 步拆成两半：这一半让 OAuth 账户能加、能同步、能发信、能在登录失效后重新登录；
Microsoft 的发件地址候选（Graph、已发送）是后一半。

## 决策

- **access token 只在内存里**，每个账户一个 `TokenSlot`，放在一把异步锁后面：同一账户的多条连接、同步、
  发信同时要 token 时只刷新一次。离过期不到 5 分钟就刷新；刚登录、刚重新登录时直接用换来的那个，不刷新。
- **被拒先刷新再试一次**：用 access token 登录被拒，`login` / `smtp_login` 当场给出新错误 `SignInRejected`
  （`kind` 仍是 `auth`，文字说 IMAP 或 SMTP 可能被关了，不再叫人检查密码）。token 不是刚刷新的，就带着它去
  要一个新的（锁里发现别人已经换过就直接用），再登录一次（`another_token`，IMAP 和 SMTP 共用；写成接收登录
  闭包的函数证明不了 `Send`）。
- **`Reauthorize` 是新的错误和 `ErrorKind`**（`"reauthorize"`）：token 端点说 `invalid_grant` 之类，或
  keyring 里没有 refresh token。记在 `TokenSlot` 里，之后直接返回、不再请求，直到 `reauthorize`。
  "登录被拒"收成 `ErrorKind::login_rejected()`（`auth` 或 `reauthorize`），`ServerProblem::login_rejected()`、
  `Error::login_rejected()`、取正文的判断都用它，后台同步、搜索、预取照登录被拒等着；`needs_sign_in()` 只认
  `reauthorize`，给前端的"重新登录"用。
- **轮换的 refresh token 先写 keyring 再用 access token**；写失败只记日志，内存里留着新的，下次刷新照样用它。
- **删除账户时拿着 token 锁删 keyring**：刷新和重新登录在锁里先看账户已有的"在删除"标记
  （`Engine::removed`），正在进行的刷新不会在删除之后把条目写回来。
- **`SignIn` 的 `finish` / `finish_with` 取 `&self`**：设计里是 `self`，那样 CLI 没法同时等回调和标准输入。
  监听在引擎的 runtime 上，丢掉 `SignIn` 就停；10 分钟没回来是 `SignInTimedOut`。
- **服务商的差异是数据**：`Provider`（scope、换 token 时的 scope、授权页参数、登录名的声明）不随构建变；
  `OAuthSetup`（端点、client、服务器预设）构建时从内置的 client 来，测试用 `MailClientBuilder::oauth_setup`
  （`test-support`）换成假的。`oauth_providers` 从引擎拿，测试里配上的也算。
- **服务器会存已发送是服务商的数据**：常量表的 `saves_sent`（Exchange Online、Gmail 都会），添加 OAuth 账户时
  写进新列 `accounts.server_saves_sent`（还没发布，直接改 `0001_init.sql`）。`Identity::server_saves_sent` 的
  猜测改成"`gmail_server` 或 `server_saves_sent`，且同登录同域"，types 里不认具体服务商，再加一家只改常量表。
- `addresses()` 这一版只有登录名（像地址的话）。

## 方案

- types：`ErrorKind::Reauthorize`、`ServerProblem::needs_sign_in`、`OAuthProvider: Hash` 和 `name()`、
  `Account::server_saves_sent` 与 `Identity::server_saves_sent` 的猜测。
- store：`Sending::own_key` 代替 `login_key`：身份自己的 keyring 键，`None` 是用账户的登录。账户怎么登录只在
  `account_credentials` 一处：IMAP 用它，SMTP 里没有自己密码的身份也用它（密码或 token 都一样）。
- core：`engine/oauth/`（`mod.rs` 的常量表、`tokens.rs` 的缓存与刷新，都是引擎的状态）；`oauth.rs`（`SignIn`、
  `OAuthGrant`、添加与重新登录，在引擎之上）。`SignIn` 只拿 runtime 的 handle 和引擎的弱引用，不认
  `MailClient`，丢掉客户端后不拽着引擎；`connection.rs` 的 `Bearer`（取 token、被拒后刷新重试），IMAP 的 `connect` 和 SMTP 的
  `SmtpLogin::connect` 都用它；`accounts::add` 让密码和 OAuth 共用添加；`Engine` 的 `oauth_setup`、
  `token_client`、`tokens`、`signed_in_again`；`Storage::set_secret`；`runtime::run_on`（`SignIn` 用）。`Runtime::run` 不能改成调 `run_on`：两层 async fn
  各存一份传进来的 future，每个引擎调用的 future 翻倍，CLI 顶层的 future 从 26 KB 变成 52 KB，Windows 上主线程
  1 MB 的栈就溢出了（CI 的 `stdout_closed` 测试，`0xC00000FD`）。
- proto：`TokenClient::request` 的表单在第一个 await 前放掉（`form_urlencoded::Serializer` 不是 `Send`，
  core 要在 runtime 上跑它才发现）。
- testkit：假 token 端点可固定发出一个 access token（`access_token`），id token 带上 `preferred_username`；
  假浏览器 `browse(url)` 从 proto 的测试挪进来，两边共用。
- frontend：账户问题是 `Reauthorize` 时显示 "Sign in to … again"。MCP 的错误说明加上 `reauthorize`。
- 测试（`catmail-core/tests/oauth.rs`）：两家各走一遍登录、添加、同步、发信、删除；粘回的地址（伪造的
  `state` 被拒）；浏览器带回 `access_denied`、丢掉 `SignIn` 后监听关闭；新引擎里同步和发信同时要 token 只刷新
  一次、轮换后的 refresh token 存下并被下一个引擎用；缓存的 token 被拒后刷新重试、刚刷新的也被拒是
  `SignInRejected`；`invalid_grant` 后是 `Reauthorize`、不再请求、重新登录后恢复；重新登录要同一服务商；
  第一次就被拒什么都不留。
- 文档：`oauth.md`（状态、错误、门面、实现顺序）、`protocol.md`、`storage.md` 的改写条目、`sending.md` 的
  已发送猜测。
