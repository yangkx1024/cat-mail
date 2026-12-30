# 迁到 zbus 6，不再用 keyring 这个打包 crate

- Date: 2026-12-30
- Type: refactor

## Background

`cargo deny` 里有三条忽略项（RUSTSEC-2026-0370、-0371、-0372）：zvariant、zbus_names、zvariant_derive 已并入
zbus 6，不再单独维护。我们停在 zbus 5，是因为 `keyring` 的稳定版 4.2 只认 zbus 5 的 Secret Service store，换成 zbus 6
的只有 5.0 预览版（#582）。

## Decisions

- **直接用 `keyring-core` 和各平台的 store，不等 `keyring` 5**：`keyring` 4.2 只做两件事，按平台选一个 store，再把
  调用转过去。它的文档也建议要自己选 store 的应用这样做。Linux 的 store 用 2.1（zbus 6），macOS 和 Windows 的还是原来
  那两个版本。没有用预览版的 `keyring` 5。
- **store 打不开时不记住失败**：`keyring` 只试一次，密钥服务比应用晚启动的话，要重启应用才读得到密码。现在下一次
  读写会再试。错误里也多了真正的原因，例如"总线上没有 org.freedesktop.secrets"。
- **D-Bus 调用放进 `zbus::block_on`**：zbus 6 去掉了阻塞接口。用 `pollster` 也能跑，但连接的收发就要靠 zbus 另起的
  线程。更新监视器在 portal 离开后等的那一分钟放在 `block_on` 外面，这时连接由 zbus 的后台线程照看。

## Implementation

- `catmail-core/src/engine/secrets.rs`：`open_store` 按平台打开 store，`KeyringSecrets` 留着它。
- `catmail-frontend/src/system/`：`portal_bus.rs`、`autostart/portal.rs`、`update/linux.rs` 和测试用的 `test_bus.rs`
  改到 zbus 6（`Value` 改名 `Variant`，构造器的错误留到 `build()`）。
- `deny.toml` 去掉那三条忽略项。
- 验证：portal 的测试跑在真的 `dbus-daemon` 上。另外在隔离的总线上用真的 gnome-keyring 手工对照过 `keyring` 4.2：
  旧版存的密码新版能读、能改、能删，反过来旧版也能读写新版存的；24 个线程同时读写没有问题；密钥服务晚启动或中途重启后
  能接着用。
