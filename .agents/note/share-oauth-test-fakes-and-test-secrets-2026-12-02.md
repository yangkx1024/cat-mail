# 共用 OAuth 测试假服务、测试钥匙串和 core 测试环境，CI 跑 rustdoc

- 日期：2026-12-02
- 类型：重构

## 背景

issue #437。OAuth 登录做完后，测试里有几份几乎一样的代码，而且已经开始走样：

- "假的 OAuth 服务商"写了三份：core 的 `tests/oauth.rs`、CLI 的 `cmd/account.rs` 测试、GUI 的
  `TestMail::signing_in_with`；`"good-token"` 写了三次。只有 core 那份给 Microsoft 设了 `rotate`。
- 拦钥匙串写入的测试 `SecretStore` 写了三份：core 单元测试的 `GatedSecrets`、`tests/oauth.rs` 的
  `Keyring`、CLI 的 `CountingSecrets`。
- `tests/oauth.rs` 自己搭数据目录、建客户端、重开客户端，和 `tests/common` 的 `env_added`、
  `Env::reopen` 重复。
- CI 不跑 `cargo doc`，只在某个平台上编译的项被 intra-doc 链接引用时，别的平台上文档会坏，一直没人发现。

## 决策

- 服务器那一半放进 testkit：`ServerState::xoauth2`、`SmtpState::xoauth2`、
  `FakeTokenEndpoint::approve_in_the_browser`。proto 的 XOAUTH2 测试也换成它们。
- `OAuthFakes` 放在 `catmail_core::test_support` 里：它要产出 core 的 `OAuthSetup`，testkit 不能依赖
  core。为此 `test-support` feature 带上 `catmail-testkit`（optional）。只有测试打开这个 feature，
  所以正式构建里不会有 testkit。原来的 `local_oauth_setup` / `local_client_secret` 收进
  `OAuthFakes::sign_in_against`。它直接把服务商配进 `MailClientBuilder`，而不是交出 `OAuthSetup`：
  每个调用方本来都要把它和 provider 配成一对，交出来只会让测试再存一份。三处都按服务商的真实行为来：
  Microsoft 每次刷新都换 refresh token。
- 测试钥匙串统一成 `test_support::TestSecrets`，自己在内存里存密钥。只要一个能用的存储的测试继续用
  `MemorySecrets`；要读回存了什么、或者要扣住写入的测试，用 `TestSecrets`。`accounts.rs` 里读回密钥的测试
  因此换成了 `TestSecrets`，生产代码 `MemorySecrets` 上只给测试用的 `values`、`len`，以及
  `fixtures::stored`，都去掉了。`hold_writes` 返回一个守卫，
  守卫在的时候写入被扣住；`write_held` 等到有写入被扣住为止；`writes` 记下写过几次。原来的
  `GatedSecrets` 是"每次 `set` 等一次放行"，用它的测试得先预放行一次、再吃掉一次通知。改成开关闸门以后，
  先加账户、再关闸门，测试更直白。用守卫是为了测试 panic 时闸门也会打开，阻塞线程上的写入不会卡住
  运行时的关闭。
- 建客户端的那串 builder 调用（数据目录、当前运行时、密钥存储）收成 `test_support::client_builder`。
  core 的单元测试、`tests/common`、CLI、mcp 的测试都用它。
- `tests/common` 拆出 `client(build)`：在自己的数据目录上建一个没有账户的客户端。服务器由调用方自己起，
  `env_added` 起服务器、加密码账户，`oauth_env` 起只认 token 的服务器。重开客户端抽成 `common::reopen`，
  `Env::reopen` 和 `OAuthEnv::reopen` 共用。
- `DraftContent`：`identities.rs`、`drafts.rs`、`oauth.rs` 改用 `common::to_bob`。`send.rs` 那份
  专门测具名收件人、CC/BCC 去重和点填充，保留原样。
- CI 在三个平台的 clippy 之后各跑一次 `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
  --locked`。clippy 带着 dev-dependency 的 feature（如 tokio 的 `test-util`）解析，doc 不带，所以这一步
  要把工作区再检查一遍。考虑过单独开一个 job 并行跑，但那样每个平台要多一次恢复缓存和装 GUI 库；照
  issue 的提议放在 clippy 后面。AGENTS.md 写进约定：文档里提到只在部分平台编译的项时，用代码样式，不用 intra-doc 链接。

## 方案

- testkit：`imap/mod.rs`、`smtp.rs`、`oauth.rs` 新增上面三个方法。
- core：`Cargo.toml` 的 feature；`src/test_support.rs` 新增 `client_builder`、`OAuthFakes`、
  `TestSecrets`、`WritesHeld`；`engine/secrets.rs` 去掉 `MemorySecrets::values` / `len`；
  `client/fixtures.rs` 去掉 `GatedSecrets` 和 `stored`，`accounts.rs`、`client/mod.rs`、
  `engine/oauth/tokens.rs` 的单元测试改用
  `TestSecrets`；`tests/common/mod.rs` 新增 `client` / `reopen` / `to_bob`；`tests/oauth.rs` 改用它们，
  `gmail.rs` 改用 `to_bob`，`watch.rs` 改用 `client_builder`。
- CLI：`test_support.rs` 去掉 `CountingSecrets`；`cmd/account.rs` 的 OAuth 测试改用 `OAuthFakes`，
  `cmd/compose.rs` 改用 `test_support::client`。mcp：`src/tests/mod.rs` 改用 `client_builder`。
- GUI：`tests/mod.rs` 去掉 `Provider` 和 `TOKEN`，改用 `OAuthFakes`，`open_client` 改收 `build` 闭包；顺手把错放在 `servers_runtime`
  上面的 `older_subject` 文档注释挪回去。
- 文档：`docs/architecture/testing.md` 补上 OAuth 假服务、`TestSecrets` 和 `tests/common` 的分层；
  AGENTS.md 写进 rustdoc 命令和 cfg 链接的约定。
- 验证：测试覆盖的行为不变，全量测试、clippy、fmt、deny 都通过。rustdoc 在 Linux 上直接跑，macOS 和
  Windows 在 Linux 上用交叉 target（`aarch64-apple-darwin`、`x86_64-pc-windows-gnu`）跑，都没有警告。
