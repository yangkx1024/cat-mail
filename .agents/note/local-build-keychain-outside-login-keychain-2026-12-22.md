# 本地构建的密码库移到 login keychain 之外

- 日期：2026-12-22
- 类型：修复

## 背景

本地签名证书 `Catmail Local Signing` 没有 Apple 团队 ID，macOS 在 `~/Library/Keychains/login.keychain-db` 的条目上记录的 `partition_id` ACL 退化为当前二进制的 CDHash。此前尝试在成功读取后删除并重建条目，但该办法并没有真正去掉 `partition_id`（现代 keychain 会重新附加它），下次本地构建换了 CDHash 后仍然对每个条目弹密码；并行同步读取又把这些弹窗堆成一串。实际事故是重新构建并启动后对 23 个账户弹出大量密码窗口；诊断时重启用户 `securityd` 还短暂锁上了 login keychain。

## 决策

- 本地构建改用独立 keychain 文件 `$HOME/Library/Application Support/Catmail-Local-Build/accounts.keychain-db`，不在 `~/Library/Keychains` 里。macOS 对这种文件不生成 `partition_id`/integrity ACL，条目的 ACL 只按当前本地证书根 + identifier `net.yangkx.catmail` 校验，同一证书签名的后续本地构建不需要再授权。
- 钥匙串密码是随机 32 字节，存在同目录的 `accounts-keychain-password`（`0600`）；目录本身 `0700`。本地构建明确禁用钥匙串交互，读不到或 ACL 不匹配时报错而不是再弹密码窗。
- keychain 默认会在闲置/睡眠后自动上锁，所以每次读写前都用保存的密码重新解锁（并设置不自动上锁的 `KeychainSettings`）；否则应用运行一段时间后，新连接/添加账户会报 `credential store error: The user name or passphrase you entered is not correct.`。解锁用互斥量串行化；测试会在使用中途外部锁上 keychain，确认读写还能自动解锁。
- `build-dmg.sh` 仅在选中 `Catmail Local Signing` 时导出编译期变量 `CATMAIL_LOCAL_KEYCHAIN=1`；Developer ID 发布构建不设它，继续使用 login keychain。本地构建的 CLI 也签成 app 的 identifier `net.yangkx.catmail`，这样 CLI 与 GUI 共用本地 keychain；发布 CLI 仍用 `.cli` identifier。
- 删掉 `KeyringSecrets` 里失败的 `KeychainMigration` 逻辑及 `keychain-local-signing-done` 标记；不再在读取时删除重建 login keychain 条目。
- 现有密码迁移：从旧构建（分区列表里仍包含当时 CDHash 的已安装 app）通过设置页导出带密码的加密完整备份；新构建恢复该备份时由 `LocalKeychainSecrets` 把密码写进本地 keychain。旧 login keychain 条目留在原处不再被新构建使用。

## 方案

- `crates/catmail-core/src/engine/secrets.rs`：`LocalKeychainSecrets`（macOS）：创建/打开私有 keychain，读写删条目，禁用交互；删除通过 `ItemSearchOptions::delete()` 返回失败状态；单元测试验证重开同一文件仍可读写。
- `crates/catmail-core/src/client/builder.rs`：`default_secrets` 在 `CATMAIL_LOCAL_KEYCHAIN` 编译期设置时使用 `LocalKeychainSecrets`，打不开直接返回错误而不回退 login keychain；否则继续用 `KeyringSecrets`。
- `crates/catmail-core/Cargo.toml`、根 `Cargo.toml`：直接依赖 `security-framework`（macOS）。
- `packaging/macos/build-dmg.sh`：本地签名时导出 `CATMAIL_LOCAL_KEYCHAIN=1`，本地 CLI 用 app identifier 签名。
- `docs/architecture/packaging.md`、`docs/architecture/storage.md`：更新本地密码库设计与迁移说明。
- 验证：完整检查与测试；用旧构建导出的带密码备份在新构建上恢复；检查本地 keychain 条目不含 `partition_id`、ACL requirement 为本地证书根；再重建一个不同 CDHash 的本地构建，确认启动和同步不再弹密码窗。
