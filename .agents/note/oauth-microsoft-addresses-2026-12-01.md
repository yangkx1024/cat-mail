# Microsoft 账户的发件地址候选

- 日期：2026-12-01
- 类型：功能（OAuth 登录的第 2 步后半，#433）

## 背景

引擎已经认 OAuth 账户（#438），但 `OAuthGrant::addresses()` 只有登录名。Microsoft 个人账户的登录名可以是
别家的地址（如 Gmail 地址），用它当 From 经 Exchange 发出，DMARC 对不上，收件方会放进垃圾邮件（实测，见
`oauth.md` 的"发件地址"）。所以登录时要找出账户能用的地址，不止一个就让用户选。

## 决策

- **只在添加账户时找**：`oauth_sign_in` 是为添加的，登录任务换完 token 后找；新加的 `oauth_sign_in_again(account)`
  从账户取服务商和登录名，不找（重新登录用不上候选，白多一次 IMAP 登录、一次 Graph）。前端的"Sign in again"
  也只需要账户 id。
- **两处都尽力而为**：Graph 和已发送并行读，各给 20 秒，失败或超时只记日志、少一些候选，登录不因此失败。
- **Graph 的 token 另换**：一次 token 只能是一个服务的（`AADSTS70011`），授权码换收发信的，再用 refresh token
  换 Graph 的（`GRAPH_SCOPE`），读完就丢。授权页一次要齐两边的权限（`MICROSOFT_SCOPE`，用宏从两段拼起来，
  不重复写），换 token 时只说收发信的（`MICROSOFT_MAIL_SCOPE`）。换 token 是 `OAuthGrant::trade_for`：Microsoft
  这时也会换掉 refresh token，它当场换上新的；这一步不计时，半路丢了旧的就不能用了。
- **找不找只看 `OAuthSetup::graph`**：Microsoft 有 Graph 的地址，Google 没有；测试把它指到假的。
- **个人还是工作账户看 `tid`**：个人账户的租户固定。个人账户读 beta 的 `/me/profile/emails`，只留微软自家域名
  （outlook、hotmail、live、windowslive、msn 开头的域）；工作账户读 v1.0 `/me` 的 `mail` 和 `proxyAddresses`，读到
  `smtp:` 项就只留其中的，`SMTP:` 是主地址。
- **微软自家域名只看域名的第一段**（outlook、hotmail、live、windowslive、msn）：候选都来自账户自己（登录名、
  Microsoft 登记的别名、自己发过的信），用户恰好有一个别人家 `outlook.` / `live.xx` 域下的地址太少见；完整的
  白名单 Microsoft 没有公开，漏掉真别名比多一个怪候选更糟（codex 审查提过，决定不改）。
- **LOGOUT 不等**：读完 From 就交出结果，LOGOUT 另起任务发；原先它在 20 秒的时限里，服务器不回 LOGOUT 时已经
  读到的地址也一起丢了（codex 审查发现）。
- **顺序即预选**：已发送里最近用过的、登录名、Graph 的（主地址在前），去重、过滤后第一个就是预选。合成是纯函数
  （`candidates`），单元测试覆盖两种账户。
- **已发送**和发信存副本用同一个找法（`send::find_sent`）。只取最近 50 封的 From：新的
  `Session::latest_senders` 先按序号取这几封的 UID，再只取 `BODY.PEEK[HEADER.FIELDS (FROM)]`，不 `UID SEARCH
  ALL`、不取摘要的其他字段，不改已读状态。候选只留 `check_address` 认的地址（和发信一样）。
- **Graph 只在 proto 里一个小客户端**（`catmail_proto::graph`），有自己的错误类型（`oauth::Error` 的文字说的是
  token 端点）；它的错误只记日志，不进 core 的 `Error`。三处带上限读响应体（远程图片、token、Graph）共用
  `http::read_capped`。

## 方案

- proto：`graph.rs`（`Graph::new(tls, base)`、`me`、`profile_emails`，不跟重定向，答复上限 256 KiB）。
- proto：`Session::latest_senders`；`http::read_capped`。
- core：`oauth.rs` 改成 `oauth/` 目录，加 `addresses.rs`（`find`、`candidates`）；`OAuthSetup::graph`（Graph 的
  地址，测试换成假的）；`OAuthGrant::trade_for`；`SignIn::begin` 带上是否添加；`exchange` 只换 token、交回 id
  token；`MailClient::oauth_sign_in_again`；`send::find_sent` 改成 `pub(crate)`。
- testkit：`FakeGraph`（只认一个 token，两个答复，可设失败、记下请求）；假 token 端点的 id token 声明可设
  （`TokenState::id_claims`）。
- 测试：proto 读两种答复和失败的分类；core 的个人账户（已发送最近用过的在前、别家地址滤掉、不改已读、留下换掉的
  refresh token 以后还能刷新）、工作账户（只留 Exchange 的地址、主地址在前）、Graph 失败时只有登录名、Google 不碰
  Graph、重新登录不找（不换 Graph 的 token、不读已发送），不是 OAuth 的账户不能 `oauth_sign_in_again`；
  服务器不回 LOGOUT 时已读到的地址照样在（假服务器拦住 LOGOUT）。
- 文档：`oauth.md`（状态、Graph、实现）、`protocol.md`、`architecture.md`、`AGENTS.md` 的 crate 表。
