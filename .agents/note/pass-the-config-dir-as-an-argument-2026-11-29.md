# 配置目录作为参数交给 frontend，去掉 autostart 的全局变量

- 日期：2026-11-29
- 类型：重构

## 背景

#411：外壳把配置目录（设置文件所在的目录）交给 `catmail-frontend` 有两种做法。开机启动是推：`run_here` 调
`autostart::use_config_dir`，目录存在 `autostart` 自己的 `OnceLock` 里，Flatpak 用它记 Background portal 最后的答复。
Windows 的 toast 是拉：GUI 从 `#[cfg(windows)] shell::config_dir()` 取到目录，作为参数交给 `notifications::install`。
以后再有系统功能要在配置目录里放东西，还得在两种做法里选一种。

## 决策

- **去掉全局变量，统一成参数**：issue 里的建议是把 `CONFIG_DIR` 提到 `system`（或 `settings`）一层，让
  `notifications` 也读它。没有这样做。配置目录本来只有外壳的 `SettingsFile` 持有，MCP 的 token（`shell::tokens`）、
  主题（`shell::themes_dir`）和 toast 图标都是外壳把路径作为参数交下去的，只有 autostart 例外。把全局变量提上去，
  已经显式传参的 toast 反而要改成依赖隐式状态。进程级的 `OnceLock` 只能设一次，测试也没法换目录。
- `autostart::available` / `state` / `set` 加 `config: Option<&Path>` 参数。只有 Flatpak 用得到它，macOS 和 Windows
  的实现忽略这个参数，签名保持一致，`mod.rs` 不用按平台分别调用。`launched_at_login` 用不到目录，签名不变。

## 方案

- `crates/catmail-frontend/src/system/autostart/`：删掉 `CONFIG_DIR` 和 `use_config_dir`，`portal.rs` 的记录文件路径
  由参数得出（`record(config)`）。各平台加上参数，macOS 和 Windows 内部互相调用的部分改成私有的 `now()` /
  `has_login_item()`。
- `crates/catmail-gui/src/shell/mod.rs`：`config_dir()` 不再只在 Windows 上编译，`run_here` 不再推送目录。设置页
  （`windows/settings/mod.rs`）调 autostart 时传入 `shell::config_dir()`。
- 文档：`docs/architecture/background.md` 的 Flatpak 一段改成参数传入；`docs/architecture/gui.md` 写明配置目录只由
  外壳持有、需要的部分由外壳作为参数交给它们。
- 验证：`portal.rs` 新加测试 `the_answer_is_kept_in_the_folder_it_is_given`（没有目录时不可用、读作关、不问 portal；
  给了目录时答复记在里面并读回）。Linux 测试与 clippy 全过，Windows 用 mingw 交叉跑 clippy。Flatpak 里的开关要在
  Flatpak 中重新确认一次能打开、能关闭。
