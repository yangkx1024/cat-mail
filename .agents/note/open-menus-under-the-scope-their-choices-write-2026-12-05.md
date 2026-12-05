# 菜单在它的选项要写的状态所在的作用域下打开

- 日期：2026-12-05
- 类型：修复

## 背景

#472（来自 #467）：nsh 的 `popup_menu` 在当前 owner 下运行选项，并在这个 owner 上挂 `cleanup`，owner 销毁就丢掉选项。
从一次按下打开的菜单，owner 是被按下的元素；菜单开着时这个元素被重做（它显示的数据变了），菜单还在，选什么都没反应。
规则行已在 `f901316` 改在窗口下打开，其余 9 处还是 `drop(popup_menu(items))`。

## 决策

- 这是 nsh 的设计（`MenuItem::on_select`：runs under the owner that showed the menu），不是 bug，在这里修。
- 共用入口 `Scope::open_menu` / `Window::open_menu`，10 处都走它；`clippy.toml` 禁掉 `popup_menu`、`popup_menu_at`。
- 作用域取选项要写的状态所在的那一层，不一律取窗口：在更宽的作用域下，选项会在它写的 signal 没了之后才跑，nsh 对此
  panic（“read or written after its owner was disposed”），从没反应变成崩溃。
  - 窗口：文件夹、列表筛选、转发、语言、发件人、规则行（窗口的状态、设置、引擎）。
  - 令牌表单（`tokens_list`）：层级和账户，写 `access`。
  - 规则表单（`rule_form`）：账户和文件夹，写 `account`、`form`；换一条规则时表单重做，菜单随之失效。
- 侧栏的文件夹行按 key 复用，同步不重做它；issue 里猜它“最可能”出问题，查下来不成立，一并改为走入口。
- 菜单对应的东西没了时关掉菜单，比留着更对，但 nsh 0.8.1 没有关菜单的办法：提了 longbridge/nsh#4484，记进
  gui.md 的「已知问题与上游」和「升级 nsh 时核对」。不按“行重做”来关：数据刷新也会重做行，菜单会被误关。

## 方案

- `crates/catmail-gui/src/shell/locals.rs`：`Scope::open_menu`、`Window::open_menu`。
- 9 处调用点和 `windows/settings/rules.rs`；`agents.rs`、`rules/dialog.rs` 从表单的 body 取 `Scope::current()` 传下去。
- `crates/catmail-gui/clippy.toml`：禁 `popup_menu`、`popup_menu_at`。去掉入口处的 `allow` 时 lint 会报。
- 测试：`a_rules_menu_outlives_the_row_that_opened_it` 现在经 `open_menu`；`cargo test -p catmail-gui` 全过。
