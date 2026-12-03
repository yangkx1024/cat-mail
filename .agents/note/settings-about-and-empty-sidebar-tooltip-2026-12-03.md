# 设置里加 About，侧栏空提示不再弹空 tooltip

- 日期：2026-12-03
- 类型：功能

## 背景

- 侧栏底部设置按钮右边那行是连接提示（离线、要重新登录等），没有提示时文字为空，但 tooltip 一直挂着：
  鼠标停在设置按钮右边的空白处，会弹出一个空的 tooltip 框。
- 设置里没有地方看当前运行的是哪个版本、哪个 commit，报问题时说不清楚。

## 决策

- 空提示：没有提示时整行文字（连同 tooltip）不渲染，只留一个 `flex_1` 的空位让右边的按钮靠右。考虑过让
  tooltip 的内容按条件出现，但 hint overlay 本身还在，空的 overlay 在各平台上怎么显示说不准，不如不挂。
- About 放在设置导航最后，和其他节一样左对齐：图标、名字、版本一行（有 commit 时带上），下面一个打开仓库的按钮。
  版本那行可选中复制。除了“版本”两个字，不加别的说明文字。
- 图标用浅色版：各系统的应用图标（dock、任务栏、Flatpak）都是它，深色主题下也一致。
- commit 来自 `catmail-core` 的 build.rs（已有，`--version` 用的）。开发构建不问 git，是 `unknown`，这时只显示版本，
  不把 `unknown` 显示出来。仓库地址写进 workspace 的 `repository`，GUI 读 `CARGO_PKG_REPOSITORY`，不在代码里再写一份。

## 方案

- `mailbox/sidebar.rs`：提示文字放进 `when(note.is_some())`。
- `windows/settings/about.rs`：新的一节；`Section::About`，`CATMAIL_GUI_SETTINGS=about` 直接打开它。
- `catmail_core::commit()`：构建知道的 commit，否则 `None`。
- `catmail_frontend::system::APP_ICON`：浅色图标的 SVG，Windows 的 `app_icon` 也改用它。
- 加了 Heroicons 的实心 `information-circle`，导航选中时用。
- 四种语言的文案：`settings.nav.about`、`settings.about.version`、`settings.about.version_commit`。
- 测试：`tests/folders.rs` 的 `the_sidebar_has_no_empty_note`（没有修复时失败）；`tests/settings.rs` 的
  `about_shows_the_version_and_opens_the_repository`（版本一行、按下打开仓库地址）。在无头 weston 里截图看过
  浅色 / 深色、英文 / 中文。
