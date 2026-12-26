# 按会话读出来的列表行有自己的类型

- 日期：2026-12-26
- 类型：重构（#572 的正文部分）

## 背景

列表按会话分组后，一行代表会话在这个列表里的几封邮件。当初的做法是在"一封邮件"的类型上加一个字段，放这一行
代表的其余邮件（`MessageSummary::others`），再在查询上加一个开关（`ListQuery::by_conversation`）。

这样"一行"的属性落在了"一封邮件"上：

- 打开的邮件、会话里的邮件、规则结果、搜索、CLI、MCP 用的都是同一个类型，在这些地方这个字段永远是空的，
  每个构造邮件的地方却都要写一遍空值。
- 类型套着自己，靠一条没人检查的约定："其余邮件"自己没有其余邮件。对一行做操作前要先把它拆开，还有一个测试专门
  守着拆得对不对。
- 同一个调用返回的东西含义取决于一个开关，而这个开关对搜索不起作用。

## 决策

- **行是自己的类型**：`ConversationRow { message, others }`。一封邮件的类型去掉 `others`，查询去掉开关。
  - 字段叫 `message`（这一行自己的那封），不叫 issue 里写的 `newest`：过滤时它是通过过滤的最新一封，
    `others` 里可以有比它新的。
- **按邮件列和按会话列是两组调用**，返回类型不同：`MailClient::list_messages` / `list_conversations`，
  `list_unified` / `list_unified_conversations`。CLI 和 MCP 只用按邮件列的那组，类型不变。
  - `list_inboxes` 没有按会话的版本：只有 MCP 用它。
- **行由 store 直接给出**，不在上层再拼：其余邮件本来就是 store 分页时查出来的。两组调用共用同一段分页和合并
  代码，区别只有两处（用哪条语句、要不要取其余邮件），收在一个内部 trait（`Listed`）里。
- **界面的邮件行始终放行类型**。搜索结果、关掉分组时的列表、其他客户端的草稿都是"没有其余邮件的行"。这样
  列表模型、选中、勾选、拖动和视图只有一条路径。
- **`others` 不共享（不用 `Arc`）**：一封邮件本身就带收件人、主题这些要深拷贝的内容，会话也都不大。
- 行显示什么、代表什么是它的方法：`flags`、`count`、`has_attachments`、`messages`、`holds`。

## 实现

- `catmail-types`：`ConversationRow`（`message.rs`）；去掉 `MessageSummary::others` / `whole` 和
  `ListQuery::by_conversation`。
- `catmail-store`（`messages/lists.rs`）：`list_conversations`、`list_merged_conversations`；`Listed`；
  原来的 `page` 拆成只管定位的 `seek` 和给行配上其余邮件的 `rows`。SQL 没有变。
- `catmail-core`：`MailClient::list_conversations`、`list_unified_conversations`。
- `catmail-frontend`：`Row::Message` / `Row::ServerDraft` 放 `ConversationRow`，`Row::conversation`；
  `list::stood_for`、`row_flags`、`row_count` 删掉；`fetch` 按是否分组选调用。
- `catmail-gui`：行视图读 `ConversationRow`；`listing::selected_messages` 给阅读栏的命令用
  （`opened::acted_on`）。
- 行为上的一处小变化：读屏文字里的"有附件"现在和行上的回形针一致，会话里任何一封带附件都算（原来只看这一行
  自己的那封）。
- 测试：store 的按会话列表测试改用新调用，并补了合并两个文件夹的断言；前端的行测试改测 `ConversationRow` 的
  方法；"拆开后不再带其余邮件"的断言随类型一起不需要了。界面的无头测试不变。
- 文档：`docs/architecture/storage.md`、`gui.md`。
