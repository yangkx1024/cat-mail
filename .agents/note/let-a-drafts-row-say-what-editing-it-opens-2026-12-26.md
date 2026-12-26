# 让 Drafts 列表的行自己说明编辑它打开什么

- 日期：2026-12-26
- 类型：重构（#572 的评论部分）

## 背景

Drafts 列表里有两种行：本机草稿，和其他客户端留在 Drafts 文件夹里的邮件。读列表时知道哪一行是哪一种，但行本身
不记，界面只好再猜一遍："列表是 Drafts，而且这一行是邮件，那它就是其他客户端的草稿"。

- 这个猜法写在 `catmail-gui` 里，只能在界面测试里测到。
- 列表里按回车或双击、阅读栏的 Edit 按钮各自拼出要打开的草稿，条件还不一样。
- Drafts 列表以后要是多出另一种邮件行，两处都会给它 Edit，然后被引擎拒绝。

## 决策

- **行多一种：其他客户端的草稿。** 读 Drafts 列表时就标好，那是唯一知道的地方。它仍然是一封邮件：和邮件行
  同一个行标识，阅读栏照常显示它，列表里画法也一样。
  - 考虑过在邮件行上加一个标记字段。那样每个邮件行都带一个几乎总是"不是"的值，而行的种类本来就是一个枚举。
- **"编辑这一行打开什么"只有一个函数回答**：本机草稿、其他客户端的草稿，或者不能编辑。
  - 它放在写信那一侧（`ComposeFrom::editing`），不在行的旁边：写信模块已经依赖列表模块，反过来会成环。
- **"阅读栏显示的是不是这一行自己的邮件"不放进这个函数。** 回车和双击编辑的是选中的行，阅读栏的 Edit 编辑的是
  正在看的那封，两处条件不同是对的。这个判断原来写了两遍（Edit 按钮、阅读栏命令作用于哪些邮件），现在是
  `Opened::shows_row` 一处。

## 实现

- `catmail-frontend`：`Row::ServerDraft`（`mailbox/list/mod.rs`，`fetch` 的 Drafts 分支构造）；
  `ComposeFrom::editing`（`composer/mod.rs`）；`Opened::shows_row`（`mailbox/conversation.rs`）。
- `catmail-gui`：`listing::edits_selected` 取代 `server_draft_selected`；`opened::edits` 取代
  `opened::server_draft`，`opened::acted_on` 用同一个判断；列表的回车 / 双击和阅读栏的 Edit 只读结果。
- 测试：`editing_a_row_opens_its_draft`、`Opened::shows_row` 的断言（都在 `catmail-frontend`，不需要界面）；
  原有的界面测试（Edit 打开写信窗口、Edit 只在显示草稿本身时出现）不变并通过。
- 文档：`docs/architecture/gui.md` 的 Drafts 一段。
