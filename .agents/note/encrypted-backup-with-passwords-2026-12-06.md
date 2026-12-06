# 口令加密的备份，带上密码

- 日期：2026-12-06
- 类型：功能

## 背景

- 第 2 期的备份不带任何凭据：换电脑恢复后每个密码账户都要重输一次密码，而应用专用密码、授权码多半只在生成时
  显示一次（QQ 重新生成还要短信验证）。
- 这是[备份与恢复](../../docs/architecture/backup.md)的第 3 期：设了口令的备份带上密码，整个文件加密。

## 决策

- **口令和密码是一回事**：`BackupOptions::passphrase` 有值就带密码并加密，没有就和第 2 期一样。没有"加密但不带
  密码"的备份，也没有"不加密却带密码"的。
- **格式是 age**（scrypt 接收者 + ChaCha20-Poly1305 STREAM），自己在 `client/backup/age.rs` 里实现读写，套在 gzip
  外面：`ring` 做 AEAD、HKDF、HMAC，新增 `scrypt`（work factor 18，和 age 工具一样；读的时候超过 20 拒绝，那是
  文件自己报的数，内存每级翻倍）。只认 scrypt 一个接收者。用 age 工具写的样本和 CI 里的 age 命令行验证互通。
- **没给口令、口令错、文件坏是三种错误**：`Error::PassphraseNeeded`、`Error::WrongPassphrase`（前端据此再问）和
  `Error::Backup`。
- **带来的密码进密钥环的新键**，不沿用备份里的键名，也不和本机现有的行共用：先把新键的名单写到 `restore/made`，
  再写密钥环，再改暂存库的行。暂存失败、被下一次暂存替换、或没等到换入就被清掉时，照名单把条目删掉。带来密码
  的行跳过第 2 期"键名只按本机的登录沿用"的比对：密码是备份自己的，发到备份里写的服务器；加密保证文件没被
  不知道口令的人改过。所以在本机恢复带密码的备份，用的是备份里的密码。
- **`secrets.json` 只从加密的文件里读**：不加密的文件里有这个条目也不认（任何人都能塞一个进去）。
- **OAuth 的 token 仍然不带**；`Db::password_keys` 只取密码账户和有自己登录的发件身份。密钥环里已经没有的密码
  跳过，不让整个备份失败。
- **CLI**：`backup --passwords` 问两遍口令，或 `--passphrase-stdin`；`restore` / `restore --check` 遇到加密的文件
  问一次，或 `--passphrase-stdin`。口令错不重问，直接失败。
- **GUI**：点 Back up 先出一个对话框，里面一个 Include passwords 开关（默认关），打开后才出现两个口令框，
  Continue 之后是保存对话框。每次都问，不记上次的选择。先做过"Back up 上面放一个开关、存在窗口状态里"：
  那样带不带密码成了经窗口状态传给 `back_up` 的参数，别的入口会悄悄沿用上次的值，改掉了。恢复加密的文件用
  已有的单行密码对话框（`form::ask_name`）问口令，对话框开着试，错了留着说明；库打不开的那一页也挂上了这个
  对话框。
- **审查后补的几处**：换入了一半（库已换入、blobs 没换完）时再暂存别的备份，不删线上的行正在用的新键；
  换入完成后先删 `restore/made` 再删目录（目录删到一半中断时不会照名单删键）；
  `age::Writer` 一块写失败后不再接受写入（原来 gzip 在 drop 时再写会下溢，debug 构建 panic）；备份对话框里
  关掉再打开开关，清掉已输入的口令（输入框是空的，值却还在）；清单的 `passwords` 改为"文件里真有密码"；
  core 拒绝空口令。密钥环删除失败后不留重试名单：留下的只是没有行引用的条目，和别处一样记日志。
- **测试里的 scrypt**：`scrypt`、`salsa20` 在 dev profile 里按 `opt-level = 3` 编。没有给测试留一个调低 work
  factor 的口子：那会是一条只有测试走的生产代码路径。单元测试直接调内部的 `with_work_factor`。
- **age 命令行怎么进 CI**：放进 flake 的 `testenv` 环境，`run.sh` 打印 `CATMAIL_TEST_AGE`，和真实服务器的变量
  一起导出；没有终端时口令经 age 自带的 `batchpass` 插件给。

## 方案

- `catmail-core`：`client/backup/age.rs`（`Writer` / `Reader`）；`mod.rs` 的 `is_encrypted`、`inspect(file, passphrase)`、
  `Entry::Secrets`；`write.rs` 写 `secrets.json`、`Sink`；`restore.rs` 的 `Staging`、`bring`、`discard`、
  `restore/made`；`MailClient::stage_restore`、`MailClientBuilder::restore` / `stage_restore` 多一个口令参数；
  `Error::PassphraseNeeded` / `WrongPassphrase`；`Storage::secrets`。
- `catmail-store`：`Db::password_keys`、`SecretUses::password_of`、`Db::rekey_secrets`（原 `unbind_secrets`，多了 `brought` 和 `Rekeyed`）。
- `catmail-types`：`Restored::passwords`。
- `catmail-cli`：`cmd/backup.rs` 的 `--passwords`、`--passphrase-stdin`，`JsonRestored::passwords`；读一行 stdin
  或在终端上问，和 `--password-stdin` 共用 `cmd::secret_line`。
- `catmail-frontend`：`settings::backup::new_passphrase` 和两个对话框的标题，确认对话框说密码随不随备份来。
- `catmail-gui`：`windows/backup.rs` 的 `options_dialog`、`passphrase_of`，开关从设置挪到 `form::toggle`；四种语言的文案。
- 依赖：`scrypt` 0.12（连带 `pbkdf2`、`salsa20`），core 直接依赖 `ring`、`base64`。
- 测试：`age.rs` 9 类篡改和截断、头部校验、age 工具写的样本；`tests/lifecycle/backup.rs` 带密码的往返、错口令和
  截断什么都不改、暂存被替换或放弃后密钥环不留条目、不加密文件里的 `secrets.json` 不认、和 age 命令行互解；
  store 的 `brought` 和 `password_keys`；CLI 的二进制级测试（口令走 stdin）；GUI headless 两个（带密码备份、
  加密备份问口令后恢复）。
- 文档：`docs/architecture/` 的 backup、cli、gui、testing 和总览；网站四种语言的备份指南、命令行、设置和隐私
  政策；两份 README；CHANGELOG 里已有的备份条目。
