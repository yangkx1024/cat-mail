# macOS 本地固定签名避免更新后反复询问钥匙串

- 日期：2026-12-22
- 类型：修复

## 背景

本地构建 `packaging/macos/build-dmg.sh` 在没有 `CATMAIL_SIGN_IDENTITY` 时用 ad hoc 签名。ad hoc 签名的 designated requirement 是二进制的 CDHash，每次重新编译都会变化；macOS 钥匙串条目的 ACL 只信任创建时记录的签名要求，所以每个本地更新后系统都会对每个账户重新弹出“catmail wants to use confidential information stored in catmail in your keychain”，要求输入登录钥匙串密码。使用同一张 Developer ID 证书签名的正式发布不会这样（要求是团队 ID + bundle id 或 Apple Developer ID 要求），但本机没有可用签名身份。

## 决策

- 为本地构建提供一张持久化的自签名代码签名证书 `Catmail Local Signing`，放在 `$HOME/Library/Application Support/Catmail-Local-Signing/catmail-signing.keychain-db` 私有钥匙串里（密码文件权限 0600），不依赖登录钥匙串里的用户私钥，也不要求用户每次输入密码来解锁签名。
- `packaging/macos/local-signing.sh` 用 openssl 生成带 codeSigning EKU 的自签名证书（10 年有效），打包成 PKCS#12 后导入该钥匙串（OpenSSL 3/4 加 `-legacy`，macOS 自带的 LibreSSL 不需要也不接受该参数），设置 partition list 让 `/usr/bin/codesign` 可使用私钥；已有身份时直接复用。
- `build-dmg.sh` 在没有 `CATMAIL_SIGN_IDENTITY` 且本地钥匙串存在该身份时自动用它签名（`codesign --keychain … --sign "Catmail Local Signing"`），不设置安全时间戳，也不参与公证或 Sparkle 更新（需要 `CATMAIL_NOTARY_KEY`/`CATMAIL_UPDATE_KEY` 的地方仍要求真正的 Developer ID 身份）。`check_signature` 对本地身份检查 `Authority=Catmail Local Signing`；完全找不到身份时保持 ad hoc 并打印提示。
- 自签名证书的 designated requirement 是 `identifier "net.yangkx.catmail" and certificate root = H"…"`，对用同一证书和 bundle id 签名的后续构建保持不变。但 login keychain 的条目会被 macOS 附加随 CDHash 变化的 `partition_id` ACL（自签名证书没有团队 ID），所以仅靠固定签名要求仍会在每次本地重建时询问；密码改存私有钥匙串（见 `local-build-keychain-outside-login-keychain-2026-12-22.md`），旧 login keychain 条目经带密码的加密备份恢复迁移。

## 方案

- `packaging/macos/local-signing.sh`（新）：创建/复用私有钥匙串与 `Catmail Local Signing` 身份。
- `packaging/macos/build-dmg.sh`：读取 `CATMAIL_LOCAL_SIGNING_DIR`（缺省为上述目录），自动发现本地身份并区分 Developer ID 与本地签名；给 `sign`、`check_signature` 和磁盘映像签名加上本地身份分支；无身份时输出提示。
- `docs/architecture/packaging.md`：说明 ad hoc CDHash 与钥匙串询问的原因、本地固定签名的位置，以及 login keychain 的 `partition_id` 限制与私有钥匙串。
- 验证：在本机创建本地身份后运行 `build-dmg.sh`，检查 `codesign -d -r-` 的 designated requirement 不再含 CDHash，而是固定证书根哈希；安装并启动应用确认签名通过，并用不同 CDHash 的本地重建验证私有钥匙串不弹密码窗。
