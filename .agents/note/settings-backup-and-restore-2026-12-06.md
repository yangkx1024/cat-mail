# 设置备份与恢复

- 日期：2026-12-06
- 类型：功能

## 背景

- 换电脑、重装系统后要逐个重配账户、发件地址和规则；删错账户会带走它的规则和草稿，库损坏时没有任何找回的办法。
- 这是[备份与恢复](../../docs/architecture/backup.md)的第 2 期：不加密、不带密码的设置备份，CLI、GUI、登录页入口。
  第 1 期（重新输入密码）已经让"没有密码的账户"有路可走。

## 决策

- **文件**：`*.catmailbackup` 是 gzip 的 tar（`tar` 0.4 去掉默认特性 + `flate2`）：`manifest.json` 在最前，然后是
  `config/` 下白名单里的配置文件、`catmail.db`、`blobs/<sha256>`。条目名从不拼进路径，只认这几种，别的跳过；
  blob 经 `BlobStore::put`，哈希和名字不符就拒绝整个文件；gzip 读到流的结尾才算数（CRC）。
- **快照**：新建最新 schema 的库，在专门开的只读连接的一个事务里把要留的表逐行拷过去。没用 `ATTACH`：路径要
  转义进 SQL，源库也得挂在可写连接上。`sqlite_sequence` 一并带上，恢复出来的库不会把旧库用过的 id 再发一遍。
  每张表必须归到"带"或"缓存"（测试枚举 schema），新迁移漏归类就失败。
- **恢复分两步**：暂存到 `<data>/restore/`（读、校验、迁移、扣下发件箱、算出要删的密钥环条目，最后写 `ready`），
  换入在拿到数据目录的锁之后、`Store::open` 之前做，每一步可重入，中途崩溃由下次打开做完（测试在 8 个中断点上
  各断一次）。没有 `ready` 的 `restore/` 是放弃了的暂存，打开时删掉。
- **两条恢复的路**：`MailClient::stage_restore`（引擎开着，GUI 暂存后重启）和 `MailClientBuilder::restore`（没有
  引擎，CLI；旧库打不开或 schema 太新也能恢复，这时读不出旧键，密钥环条目留着不删）。设计里写的自由函数
  `backup::restore` 没做：拿锁、取密钥环都是 builder 已有的。
- **配置文件**：带哪些是 core 里的白名单（`settings.json`、`mcp-tokens.json`、`themes/*.json`），因为 CLI 也做备份，
  而 macOS 上配置目录就是数据目录，不能整个目录打包。写这些文件的 crate 各有一个测试断言文件名在名单上。恢复时
  内容随 `StagedRestore` 在内存里交还，调用方用 `write_config` 写回：引擎不认识配置目录。
- **不覆盖文件**：`catmail backup` 照 CLI 的约定从不覆盖。GUI 的保存对话框已经问过，所以 `BackupOptions.replace`；
  这时目标旁边建不了临时文件（Flatpak 的文档 portal）就原地写。
- **发件箱扣下**：恢复出来还在排队的邮件改成 `unknown`，由用户决定重发还是取消：做备份的机器之后可能已经发了。
- **GUI 的重启**：走正常的退出路径（`QuitReason::Restore`），最后调 nsh 的 `desktop::restart()`；Flatpak 里沙箱随
  进程结束，改用更新已有的 portal `Spawn`。重启后的引擎知道自己刚换入了备份（`MailClient::restored`）：一定开
  窗口，提示一次。写信窗口关不掉时退出被取消，暂存留着，下次启动生效。
- **评审后的几处修正**（codex 的九条，逐条核实后修了六条）：
  - **密钥环条目只按本机存它时的登录沿用**：备份里键名和服务器写在一起，改掉 IMAP 主机、键名不动，恢复后自动同步
    就把本机存的密码发到那台主机。暂存时逐个键比对本机的库（`Db::secret_uses` / `unbind_secrets`），对不上的行换
    新键名，照"换了机器"重新输密码；旧键随现有的清理名单在换入时删掉。本机的库读不出来时全部换新键名，旧条目
    留着（多个数据目录共用密钥环，不能凭文件里的名字去删）。讨论过对不上就拒绝恢复、强制加密，都没采用：这里只
    堵"用户什么都没做凭据就发出去"这一条路，代价是库损坏后恢复要重新输一次密码。
  - **空库**：备份里的 `catmail.db` 是 0 字节时 `Store::open` 把它建成新库，`--check` 和恢复都成功，数据目录被
    一个空库换掉。打开之前先读 `user_version`，必须等于清单里的 `schema`。
  - **Sent 里多一份**：`withhold` 的注释说"存之前会先找"，其实只有 `attempts > 1` 才找，而"标记为已发送"把计数
    清零。恢复时已投递、还欠 Sent 副本的条目计数至少为 1；`mark_sent` 之后计数为 1。
  - **原地写**：建临时文件的任何失败都会原地截断再写，现在只认权限不足（Flatpak 的 portal）。portal 报的是不是
    这个错后来在 Flatpak 里实测：文档 portal 允许在文档目录里建临时文件再改名，正常情况走不到原地写。
  - **`restore --check`** 提到数据目录和日志之前处理，不再留下 `logs/`。
  - **确认之后关主窗口**：暂存、写回设置、重启改成应用级的任务（`shell::in_root`），不跟着问的那个窗口。
  - 没修的三条：CLI 在锁外检查目标（要另一个进程恰好在几毫秒里加账户）、确认后文件被换（换进来的也得是合法
    备份；第 5 期自动备份时再看）、GUI 不提示缺的附件文件（只在源机器当时就丢了时出现）。
- **选好文件就关设置对话框**：实测（Flatpak 和本机构建都一样）设置对话框盖在窗口的提示和确认对话框上面，
  备份完成的提示被挡住一半，恢复的确认对话框完全看不到，像是卡住了。`backup::back_up` / `restore` 多一个
  `chosen` 回调，文件选定时调用，设置页传 `close`；登录页和打不开库的窗口传空的。取消文件对话框时设置留着。
- **备份完成的提示只说文件名**：Flatpak 里保存对话框给的是文档 portal 的路径（`/run/user/<uid>/doc/<id>/…`），
  不是用户选的位置；和保存附件的提示一样只显示文件名。
- **设置写回失败**：最初做成不重启、弹一条会消失的提示，评审时改了。库这时已经暂存好，下次启动一定换入，留在
  原来的应用里做什么都留不下来，提示还一闪而过。现在用对话框说清楚哪一半恢复了（账户、规则、草稿）、哪一半
  没有（设置、主题、MCP 令牌，带原因，沿用现有的），只有一个 Restart，关掉也照样重启。
- **引擎打不开时的 GUI 恢复入口**：最初只有 `catmail restore`，评审时补上：库坏了正是最需要恢复的时候，而用户
  面前只有 GUI 的一行错误。主窗口在原因下面多一段说明和 Restore from a backup，走同一个流程。
  - core 加 `MailClientBuilder::stage_restore`（`restore` 的前一半，只暂存）和 `MailClientBuilder::restorer`
    （同目录、同密钥环、不带锁的 builder；打开会消耗 builder，所以要先取）。GUI 只暂存不换入：这样重启后的引擎照样
    报 `restored()`，开窗口、提示一次，和引擎开着时的恢复是一条路。
  - `engine.rs` 的失败状态带上这个 builder，`engine::opened` 的错误变成 `Failure { reason, restorable }`。
    `AlreadyRunning` 和 `DataDirNotOwned` 不给入口。
  - 确认对话框按"会替换本机的一切"问：打不开的库也是用户的。
- **CLI 的登录提示**：`reauth_hint` 换成 `login_hint`，`auth` 也提示（`account password` / `identity password`），
  OAuth 账户的 `auth` 不提示。`PasswordOf` 从 `catmail_frontend::login` 下移到 `catmail-types`，加 `sending`
  （发信用谁的登录），GUI 和 CLI 共用；`MailClient::set_password(PasswordOf, …)` 按它分派。顶层错误不知道是哪个
  账户，只对 `Error::NoPassword` 给通用提示：`AuthFailed` 可能是 `account add` 刚输错的密码。
- 以 `age-encryption.org/` 开头的文件报"加密的备份，请更新 catmail"：第 3 期的文件落到这一版手里时说得清。

- **模块放在哪**：五个目录各自正好到了 deslop-please 的 15 项上限，新模块不加白名单，按层次归位：
  - store 的快照和迁移合成 `schema/`：快照要一个最新 schema 的空库，表的归类也跟着迁移走。
  - core 的 `backup/` 放到 `client/` 下：只有 `MailClient` 和 builder 调它。试过放进 `engine::storage`，`storage`
    变成目录模块后被判浅模块（露出 26 / 48 个函数），还和 `logging` 成环（`commit()`），收窄 `Storage` 的接口是另
    一件事，所以没走这条路。
  - core 的集成测试 `shut_down.rs` 和 `backup.rs` 合成一个测试 crate `tests/lifecycle/`：都是数据目录在两个引擎
    之间的事（放开、换入）。
  - CLI 的 `sign_in.rs` 只有 `account` 用，成了 `cmd/account/sign_in.rs`。
  - frontend 的文案放进 `settings/backup.rs`：入口在 Settings › General，带的也是设置文件。

## 方案

- `catmail-types`：`backup.rs`（`BackupManifest`、`BackupScope`、`BackupAccount`、`BackupCounts`、`Restored`），
  `PasswordOf`。
- `catmail-store`：`schema/`（原来的 `migrate.rs` 和迁移清单挪进来；`backup.rs`：`SCHEMA_VERSION`、`Store::snapshot_settings` / `check` / `close`、
  `Db::secret_keys` / `backup_counts`），`Outbox::withhold`，`BlobStore::pinned`。
- `catmail-core`：`client/backup/`（`mod.rs` 格式与白名单、`write.rs`、`restore.rs`；公开路径 `catmail_core::backup`），`MailClient::back_up` /
  `stage_restore` / `restored` / `set_password`，`MailClientBuilder::restore`，打开引擎时的换入和清 `backup.tmp/`，
  `Error::Backup`。
- `catmail-frontend`：`settings/backup.rs`（默认文件名、确认对话框的文案），`QuitReason::Restore`，
  `SettingsFile::stop_saving`。
- `catmail-gui`：`windows/backup.rs`，Settings › General 的一组按钮，登录页的 Restore from a backup，
  `shell::restart_restored` / `stop_saving_settings`，四种语言 17 条文案。
- `catmail-cli`：`cmd/backup.rs`（`backup`、`restore [--replace]`、`restore --check`），`output::login_hint`，
  `JsonBackup` / `JsonRestored`；`confirmed` 从 `rules.rs` 挪到 `cmd/mod.rs` 共用。
- 测试：store 9 个（表的归类、快照内容、id 不复用、扣下发件箱等）；core 单元 6 个（白名单、条目名、换入与中断）、
  `tests/lifecycle/backup.rs` 10 个（往返、引擎开着暂存、放弃的暂存、配置文件、不覆盖、坏文件什么都不改、条目名带 `../`、
  盖过打不开的库、`0001` 时期的备份迁移、缺的 blob）；frontend、mcp 的白名单与文案；GUI 五个 headless
  （设置里备份、登录页恢复并重启且设置写回、库打不开时恢复、设置写不回去时的对话框、确认后关掉窗口照样重启；测试的配置目录用
  `shell::TEST_CONFIG_DIR` 给）；CLI 的往返和 `login_hint`。
- 文档：`docs/architecture/` 的 backup、storage、cli、gui、background 和总览；网站四种语言新的"备份与恢复"指南，
  数据位置、设置、命令行三页；CHANGELOG。
