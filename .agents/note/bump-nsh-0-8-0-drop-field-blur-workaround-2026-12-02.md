# nsh 升到 0.8.0，去掉输入框失焦的绕开

- 日期：2026-12-02
- 类型：重构

## 背景

nsh 发布了 0.8.0，包含此前钉在 main 上要等的修复（#3681、#3685、#3679、#3235、#3698、#3669、#3748，钉的
`c1df2c52` 在 v0.8.0 之内）。0.8.0 还带了 longbridge/nsh#3846：macOS 和 Linux 上在输入框外按下时结束输入框的编辑
（Windows 早就这样），无头的 nsh-testing 也一样。外壳为此在 GTK（capture 阶段的手势）和 AppKit（本地事件
monitor）各写了一份（#248），现在重复了。

## 决策

- 回到 crates.io 的 0.8.0，`deny.toml` 的 `allow-git` 去掉 longbridge/nsh。
- 两份失焦都删掉，用 nsh 的。nsh 的规则和我们的基本一样（按在别的输入框上、或 `focusable: false` 的视图上时不
  动焦点，后者本来也该这样）。
- 0.8.0 的其他行为变化对我们没影响：应用菜单补全标准菜单（#3842）认得出 macOS 上自己建的 App/Edit/Window，
  Windows、Linux 不设应用菜单；元素改名（#3890）我们没用到旧名。`gui.md`「升级 nsh 时核对」的几项（文字大小、
  Windows 的 Ctrl+Q、Linux 的 SIGTERM、Linux 通知）在 0.8.0 里没变。

## 方案

- `Cargo.toml`、`Cargo.lock`、`deny.toml`；vendored 的 nsh skills 换成 v0.8.0 的。
- `shell/gtk.rs` 删 `blur_on_press_outside`；`shell/appkit.rs` 删事件 monitor、`blur_outside`、`field_of`、
  `root_of`，`catmail-gui/Cargo.toml` 去掉只有它们用的 AppKit feature。
- 新测试 `a_press_outside_the_search_field_gives_the_keys_back_to_the_list`（`src/tests/reading.rs`）：⌘F 进搜索框，
  点一封邮件，按 E 归档。确认过焦点留在搜索框时 E 打进了搜索框、服务器上没有归档。
- 文档：`gui.md`、ROADMAP。
- 验证：Linux 上 fmt、clippy、rustdoc、全部测试、cargo deny；macOS、Windows 目标交叉 clippy。macOS 上点输入框外
  失焦要在真机上看。
