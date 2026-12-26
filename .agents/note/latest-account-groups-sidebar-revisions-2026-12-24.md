# 账户分组侧栏的最终布局

- 日期：2026-12-24
- 类型：功能

## 背景

账户分组最初沿用旧侧栏：All Inboxes 直接展开统一文件夹，非角色文件夹和标签各藏在一行 Folders / Labels 下面。本地最新构建改成每个根分组都有可单击的根行：All Inboxes 根行选中 `Place::Inboxes`，自定义组根行选中 `Place::GroupInboxes`；根行下面直接列出收件箱、草稿、发件箱、角色文件夹，以及按规范化路径直接嵌套的普通文件夹和 Gmail 标签。

## 决策

- 新增 `Place::Inboxes` 作为 All Inboxes 根行的位置，默认起点也改为它；`Place::GroupInboxes` 继续作为自定义组根行。`Place::Unified` / `GroupUnified` 仍是根行下的具体文件夹行（含显式 Inbox 子行）。
- `SidebarSettings` 增加 `all_inboxes_open`（默认展开），与 `collapsed_groups` / `accounts_open` 一起保存根行折叠状态；All Inboxes 根行使用 `FolderIcon::Inboxes`（新 `inbox-stack` 图标）。
- 去掉 Folders / Labels 两行虚拟分组：顶层普通文件夹和标签在角色文件夹后直接列出，子层级仍按 `UnifiedFolder::parent()` 挂在各自父项下，默认展开，用户可逐项折叠。`Folds::reveal` 只展开实际存在的中间父行。
- 文件夹右键菜单把 Trash 和 Junk 的永久清空统一成共享的 `EraseFolder`，同时支持账户文件夹与统一文件夹；All Inboxes 根行右键打开分组菜单。

## 方案

- `catmail-frontend/src/settings/sidebar.rs`：`SidebarSettings::all_inboxes_open`。
- `catmail-frontend/src/mailbox/mod.rs`、`sidebar.rs`、`list/mod.rs`、`refresh.rs`：`Place::Inboxes`、根行模型、直接嵌套树、默认起点与列表/刷新适配。
- `catmail-gui/src/mailbox/sidebar.rs`：识别 `Place::Inboxes` 作为可拖动根行、折叠写入 `all_inboxes_open`、右键分组菜单；`folder_commands.rs` 使用共享 `EraseFolder`。
- `catmail-gui/assets/heroicons/{outline,solid}/inbox-stack.svg`、`icons.rs`、`folders.rs`：All Inboxes 图标；四种语言补 `folder.all_inboxes`。
- 测试：前端侧栏模型测试改到新树形；GUI 测试更新 All Inboxes 折叠与分组内文件夹选择，并补回 `Refresh::after` 的 Drafts 服务端草稿删除回归测试。
