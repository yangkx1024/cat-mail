# nsh 升到 0.9.0，文件夹和规则被删时关掉它们的菜单

- 日期：2026-12-09
- 类型：功能

## 背景

nsh 发布了 0.9.0：Rust API 改成和 TSX 同名，旧名字直接删掉；WebP 解码成了可选 feature。它也带了
longbridge/nsh#4484 的修复（#4491）：显示菜单的 owner 销毁时，开着的菜单跟着关。gui.md「升级 nsh 时核对」记着，
有了它就接上 #472 的第 2 点：菜单对应的文件夹或规则被删了，菜单关掉，而不是留着、选了再报错。

## 决策

- 改名只碰到两处：`virtual_list` → `list`（消息列表里同名的局部变量改成 `list_ref`），`set_clipboard` →
  `set_clipboard_text`。
- Linux 和 Windows 另开 `webp`：写信窗口的 rich editor 用 nsh 的 `image` 显示内嵌图片，来信里的 WebP 不开就只剩
  GDK 的 loader（多数系统没有）。macOS 的平台 crate 没有这个 feature，系统自己解。
- 关菜单：nsh 只在显示菜单的 owner 销毁时关，没有主动关的接口。菜单不能开在行的 owner 下（行随数据刷新重做，
  菜单会被误关），所以新加 `Scope::open_menu_while(present, items)`：在作用域下建一个只跑一次的 effect 当这个菜单的
  owner，里面用 `computed(present)` 和一个 effect 显示菜单；`present` 由真变假时内层 effect 重跑，上一次运行的
  cleanup 关掉菜单。数据刷新而东西还在时 memo 不变，菜单不动。
- 不在菜单关闭（answer 结算）时销毁这个 owner：选中和关闭是平台分开发的两个事件，先后不定，先销毁会丢掉选择。
  改为下一个菜单打开时销毁上一个（nsh 一次只显示一个右键菜单），作用域销毁时随之销毁，留下的最多一个。
- 只有文件夹（侧栏，含账户标题）和规则行的菜单对应会被别处删掉的东西；其余菜单（筛选、转发、表单里的选择）
  照旧用 `open_menu`。
- gui.md「升级 nsh 时核对」其余四项（文字大小、Windows 的 Ctrl+Q、Linux 的 SIGTERM、Linux 通知）在
  v0.8.1..v0.9.0 里都没变：`set_font_scale` 仍只在嵌入的 AppView 上，Ctrl+Q 仍只经应用菜单，`session.rs` 没改，
  Linux 通知仍不用 GNotification。

## 方案

- `Cargo.toml`、`Cargo.lock`：nsh 0.9.0，`webp`；vendored nsh skills 同步到 v0.9.0。
- `crates/catmail-gui/src/shell/locals.rs`：`Scope::open_menu_while`、`Window::open_menu_while`。
- `mailbox/folder_commands.rs`（文件夹或账户还在）、`windows/settings/rules.rs`（规则还在）改用它。
- 文档：gui.md 的「已知问题与上游」和「升级 nsh 时核对」，ROADMAP 里启用的 feature。
- 测试：`a_folder_menu_closes_when_its_folder_is_deleted`（另建一个文件夹刷新侧栏时菜单还开着，删掉后关掉）、
  `a_rules_menu_closes_when_its_rule_is_deleted`；`open_menu_while` 不看 `present` 时两个都失败。macOS 和 Windows
  的代码在 Linux 上用交叉 clippy 检查过，真机上关菜单的效果还没看。
