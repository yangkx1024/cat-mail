# XOAUTH2 登录与 `accounts.auth` 列

- 日期：2026-12-01
- 类型：功能（OAuth 登录的第 1 步，#433）

## 背景

OAuth 登录的设计（`docs/architecture/oauth.md`）要求协议层能用 access token 登录 IMAP 和 SMTP，账户能记下
自己怎么登录。这一步只做这两件，引擎、前端都还不产生 OAuth 账户，行为不变。

## 决策

- **`Credentials { username, secret }`，`Secret::{Password, Bearer}`**：秘密的种类决定登录方式，不按服务商
  分支。`Secret` 的 `PartialEq` 要求种类和值都相同，引擎合并发件身份的登录时用它代替直接比较密码。
- **token 只走 XOAUTH2**：服务器不提供时报 `Unsupported("XOAUTH2")`，不退回 PLAIN / LOGIN 把 token 当密码发。
- **机制归 `Credentials` 选**：`Credentials::login` 按秘密和服务器提供的机制给出一个 SASL 机制值（`Sasl`：
  名字、初始应答、被拒后怎么回），或"没有 SASL 机制的密码"。IMAP 和 SMTP 共用它，"token 只走 XOAUTH2"
  只写一处；两边只各自处理密码的退路（IMAP `LOGIN`，SMTP `AUTH LOGIN`）。
- **第二个挑战的回答**：Gmail 拒绝 XOAUTH2 时先回带原因的挑战，要空行才给 NO；回 `*` 会得到 BAD、丢掉原因。
  所以 `Sasl::after_refusal`：XOAUTH2 回空行，其余回 `*`。SMTP 在初始应答后收到 334：内容为空是要把应答
  单独再发一行；此后（或直接）再收到 334 是又一个挑战，按机制回答。两步依次判断，单独重发后的拒绝也能
  读到 535 和原因。
- **`accounts.auth`**：`TEXT NOT NULL DEFAULT 'password'`，取值 `password` | `microsoft` | `google`，直接改
  `0001_init.sql`（0.1.0 还没发布）。Rust 侧 `AccountAuth::{Password, OAuth(OAuthProvider)}`，服务商只有设计里
  的两家。`insert_account` 多一个 `auth` 参数，而不是放进 `NewAccount`：它和 `secret_key` 一起说明 keyring
  条目里存的是什么，由添加账户的那条路决定，不是用户填的。
- 默认值让测试里手写的 `INSERT INTO accounts` 不用改。

## 方案

- `catmail-types`：`OAuthProvider`、`AccountAuth`（文本往返），`Account.auth`。
- `catmail-store`：`accounts.auth` 列，`Accounts::insert` / `Db::insert_account` 收 `auth`。
- `catmail-proto`：`credentials.rs` 的 `Secret`、`Credentials::login`、`Login`、`Sasl`、`sasl_plain` /
  `sasl_xoauth2`；IMAP `Connection::authenticate` 收 `Sasl`；IMAP `Session::authenticate`、SMTP
  `Session::login` 用 `Credentials::login`。
- `catmail-core`：构造 `Credentials::password`，身份登录的合并比较 `secret`；添加账户传 `AccountAuth::Password`。
- `catmail-testkit`：假 IMAP 的 `auth_xoauth2`、`xoauth2_challenge`，假 SMTP 的 `XOAUTH2` 机制、
  `xoauth2_challenge` 与 `initial_response_apart`（无视命令里的初始应答，用空 334 单独要）；两边都把密码当作唯一有效的 token。两个假服务器共用新模块 `sasl.rs`（解码、按机制核对
  应答、Gmail 式拒绝的原因），IMAP 的 PLAIN 和 XOAUTH2 合成一个分支。期望的应答在 testkit 里自己写出，不用
  客户端的编码器，测试才连编码器一起验。
- 测试：XOAUTH2 编码（Google 文档的例子）；IMAP / SMTP 用 token 登录、两种拒绝方式都得到 NO / 535 和原因（SMTP 还
  有单独要初始应答的情形）、
  不提供 XOAUTH2 时报错且不发 token；`AccountAuth` 的存取。
- 文档：`protocol.md` 的认证、`storage.md` 的凭据、`oauth.md` 的状态。
