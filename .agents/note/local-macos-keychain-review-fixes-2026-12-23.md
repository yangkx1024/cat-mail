# 本地钥匙串失败报错并兼容 LibreSSL

- 日期：2026-12-23
- 类型：修复

## 背景

#524 的评审指出本地签名路径的四个问题：本地钥匙串打不开时会静默回退到 login keychain，导致弹窗复现且期间写入的密码丢失或过期；`local-signing.sh` 固定使用 `openssl pkcs12 -legacy` 并用 `2>/dev/null` 吞掉错误，而 macOS 自带的 LibreSSL 没有这个参数；`LocalKeychainSecrets::delete` 丢弃了 `SecKeychainItem::delete()` 的状态，删除失败仍报成功；`packaging.md` 与脚本头部还声称同一本地证书点一次 Always Allow 就能避免后续询问，和 `partition_id` 的说明矛盾。评审希望验证 Apple Development 证书方案，但本机没有可用的 Apple Development 身份，因此按"不采用该方案"的分支修复这些问题。

## 决策

- `default_secrets` 改为返回 `Result`，`CATMAIL_LOCAL_KEYCHAIN=1` 的构建在本地钥匙串打开失败时直接把错误返回给 `open` / `restore` / `stage_restore`，不再回退 login keychain。
- 删除条目改用 `ItemSearchOptions::delete()`（`SecItemDelete`）并检查返回状态；`ERR_SEC_ITEM_NOT_FOUND` 仍视为成功，其他错误返回给调用方。
- `local-signing.sh` 通过 `openssl pkcs12 -help` 判断是否支持 `-legacy`：OpenSSL 3/4 加该参数，LibreSSL 不加，并去掉 openssl 调用的 `2>/dev/null`，让真实错误可见。
- 文档和笔记统一说明：本地证书固定了签名要求，但 login keychain 的自签名证书仍会得到随 CDHash 变化的 `partition_id`，因此本地构建的密码存私有钥匙串；旧条目通过带密码的加密备份迁移。

## 方案

- `crates/catmail-core/src/client/builder.rs`：`default_secrets` 返回 `Result` 并在三个调用处传播错误。
- `crates/catmail-core/src/engine/secrets.rs`：`LocalKeychainSecrets::delete` 使用 `ItemSearchOptions::delete()` 并映射状态。
- `packaging/macos/local-signing.sh`：按 openssl 能力选择 `-legacy`，移除 openssl 错误重定向；更新脚本头部注释。
- `docs/architecture/packaging.md`、`docs/architecture/storage.md`、`.agents/note/macos-local-signing-identity-2026-12-22.md`、`.agents/note/local-build-keychain-outside-login-keychain-2026-12-22.md`：消除 Always Allow 与 `partition_id` 的矛盾，补充失败处理与迁移说明。
- 验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`、`cargo test --workspace --locked`；分别在 LibreSSL（`/usr/bin/openssl`）和 Homebrew OpenSSL 下运行 `local-signing.sh` 到临时目录，再用 `security find-identity` 确认导入成功。
