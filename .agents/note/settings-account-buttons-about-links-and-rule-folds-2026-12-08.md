# 设置里的账户按钮间距、关于页链接和规则按账户折叠

- 日期：2026-12-08
- 类型：修复

## 背景

三处界面细节：

- Settings › Accounts：账户行的"更改密码"和"删除"两个图标按钮直接放在行里，吃的是行的 12 px 间距；下面身份行的
  按钮装在一组 2 px 间距的按钮里，两行的按钮对不齐、疏密不一。
- Settings › About：网站和仓库两个链接横排，窄时换行，不整齐。
- Settings › Rules：规则按账户分组，但账户多、规则多时没法收起别的账户。

## 决策

- 账户行的按钮和身份行一样装进一个 2 px 间距的按钮组，两行按钮落在同一列。
- 关于页的链接改成上下排列，左对齐（`items_start`，不撑满宽度）。
- 规则分组的标题用侧栏的同一套：`motion::fold` 带动画收起，行尾 `buttons::fold_button`，点标题整行也折叠（标题
  没有别的事可做，和侧栏账户标题一致）。折叠状态只记在窗口里（`Folded`），默认全部展开，不写进设置：设置页是
  偶尔打开的地方，记住折叠的意义不大。
- 键盘和读屏（审查意见）：标题行和折叠按钮都接收按下，nsh 里两者都会成为 Tab 的一站，做同一件事。标题行设
  `focusable(false)`，键盘只停在折叠按钮上；`fold_button` 报出 `expanded`，侧栏、写信的引用和规则页的折叠按钮
  都受益。侧栏账户标题同样改了。没有采用"整行做成一个按钮、箭头只是装饰"：效果相同，却要丢掉箭头的悬停和提示，
  也和侧栏不一致。图标按钮（`button_box`）都没有焦点框，是全应用的事，不在这里改。
- 标题后面淡色写这个账户的规则数（只是数字，和标题同字号），收起时也看得到里面有多少。
- 可折叠的分组做成 `settings::folding_part`，放在 `part` 旁边，共用 `part_heading`，规则页只管折叠状态；以后改
  `part` 的样子，两种分组一起变。
- 侧栏和规则页都需要"Collapse / Expand 某某"的读屏名字：`sidebar.rs` 的 `fold_label` 挪到 `buttons.rs`，键改名为
  `common.collapse` / `common.expand`。`fold_button` 仍然接收完整的名字：写信窗口的引用折叠按钮有自己的说法
  （Show / Hide quoted text）。

## 方案

- `crates/catmail-gui/src/windows/settings/accounts.rs`：账户行按钮包成一组。
- `crates/catmail-gui/src/windows/settings/about.rs`：链接竖排。
- `crates/catmail-gui/src/windows/settings/mod.rs`：`folding_part`（`motion::fold`，标题后是计数，行尾 `fold_button`）；内容的
  上边距让第一条规则和原来同一高度。`rules.rs` 的 `account_rules` 用它。
- `crates/catmail-gui/src/buttons.rs`、`mailbox/sidebar.rs`、`locales/*.json`：`buttons::fold_label`。
- 设置对话框加了 `test_id("settings")`，测试里区分和侧栏同名的折叠按钮。
- GUI 测试 `an_accounts_rules_fold_in_settings`：标题的计数随新规则从 1 变成 2；按钮收起、展开账户的规则，
  `expanded` 跟着翻转，点标题也收起。按钮位置用 nsh-testing
  的 `layout` 量过：账户行和身份行的按钮在同一列，两条链接上下排列。
- 文档：`docs/architecture/rules.md` 的 GUI 一节、`docs/architecture/gui.md` 的 About。
