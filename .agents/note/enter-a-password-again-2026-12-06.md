# 重新输入密码

- 日期：2026-12-06
- 类型：功能

## 背景

- 密码账户的密码在服务商那里改了，或密钥环里的条目没了，只能删掉账户重加，而删账户会带走它的规则、草稿和
  发件箱。读不到密码时的错误也只说 "remove it and add it again"。
- 这是[备份与恢复](../../docs/architecture/backup.md)的第 1 期：设置备份不带密码，恢复到另一台机器之后每个密码
  账户都要靠它补上密码。和备份无关也该有。

## 决策

- core 加 `MailClient::set_account_password` / `set_identity_password`，都带 `Verify`。账户只登录 IMAP 验证：
  服务器配置没变，SMTP 一时不通不该拦着收信；身份登录它的 SMTP。登录成功才原地改写密钥环条目，键和行都不动。
- 账户和身份的写入是同一套（`Storage::replace_secret`）：写完再读一次行，行不再指着这个键（刚被删掉）就把
  条目删回去，不留孤立凭据。考虑过账户照 OAuth 重新登录的做法拿着 token 缓存的锁写（删除等写入）：那把锁防的
  是刷新把 refresh token 写回来，密码账户没有刷新；两套做法防同一件事，各要各的测试，所以锁只留给 OAuth。
- 行在、条目不在是新的 `Error::NoPassword`，`ErrorKind::Auth`：后台同步像登录被拒一样等着，前端按同一条路给
  入口。没有另加 `ErrorKind`，前端和退出码都不用多一个分支。
- 换好之后和重新登录一样：清掉登录被拒的状态、把等着的发信提前、叫醒后台同步。身份的只动它自己的发信
  （`Outbox::bring_forward_identity`）。验证用的那条 IMAP 连接放回连接池，不白登一次。
- `Identity` 加 `own_login`（`secret_key IS NOT NULL`）：前端要知道哪个身份有自己的密码。CLI 的 `--json` 也带上。
- GUI：侧栏的连接说明从"要重新登录的账户"改成 `Remedy`（重新登录，或输入谁的密码）。OAuth 账户的
  `Auth`（服务器不收 token）不给按钮。Settings › Accounts 给密码账户和有自己登录的身份各加一个钥匙按钮，
  登录没出问题时也能改。对话框就是改名用的那个只要一行字的对话框，加一个 `masked`：标题说是谁的密码，不另加
  说明文字，也不另写一个对话框。谁有密码可给（密码账户、有自己登录的身份）只在 `PasswordOf::of_account` /
  `of_identity` 里判断，GUI 不自己看 `auth` 和 `own_login`。
- CLI：`account password <账户>`、`identity password <id>`，沿用 `--password-stdin` / `--no-verify`；OAuth 账户、
  用账户登录的身份在问密码之前就报错，指向该用的命令。

## 方案

- `catmail-types`：`Identity::own_login`。`catmail-store`：`identities` 的列、`Outbox::bring_forward_identity`。
- `catmail-core`：`accounts.rs` 的两个函数，`Error::NoPassword`，`Engine::identity_signed_in_again`，
  `Status::forget_rejected_send`，`Storage::replace_secret`。
- `catmail-frontend`：`login::PasswordOf`（`of_account`、`of_identity`、`set`）、`password_title`，
  `mailbox::Remedy`；`fixtures::identity`。
- `catmail-gui`：`windows/login.rs` 的 `enter_password`，`form::NameRequest::masked`，侧栏按钮，设置里的钥匙
  按钮，四种语言的三条文案。
- `catmail-cli`：`cmd/account.rs`、`cmd/identity.rs`，`JsonIdentity::own_login`。
- 测试：core 的 `accounts.rs` 单元测试（写入与删除并发）、`tests/sync`（条目不在）、`tests/watch.rs`（后台同步
  立刻恢复）、`tests/identities.rs`（等着的信立刻发出）；frontend 的 `connection_note`；GUI 的
  `takes_a_password_again_once_the_server_rejects_it`；CLI 两条。
- 文档：`docs/architecture/` 的 storage、cli、gui、oauth、backup，网站四种语言的命令行、设置、入门，CHANGELOG。
