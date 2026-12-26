# 编辑服务器端草稿

- 日期：2026-12-26
- 类型：功能（#539，设计见 #565）

## 背景

Drafts 列表同时显示本机草稿和服务器 Drafts 文件夹里由其他客户端写的草稿，但后者此前只是普通邮件行：可以读、移动、
删除，没有 Edit。出现在 Drafts 里的草稿都应该能接着写。

#539 的前两版把原邮件记成新草稿"上一次上传的副本"（`remote_*` 和 `remote_message_id`）。评审里复现了两个问题，
都出在这个记法上：

- `remote_message_id` 假定 Message-ID 是我们每次上传新生成的，删除副本按它查找。原邮件的 Message-ID 是别人的：
  导入后、第一次上传前，其他客户端以同一个 Message-ID 再存一次，这边删除草稿就把对方的新版本删掉了。
- 没有 Message-ID 的草稿不能编辑，Gmail 上导入还要联网到草稿标签里查 UID。

另外，打开一封草稿就会用我们的模型把它在服务器上重写一遍，哪怕什么都没改。

## 决策

- **草稿指向它取自的那一行邮件**，放在新表 `draft_originals`（迁移 `0004`）里，不动 `remote_*`。其他客户端重新
  保存的版本是另一行，原来那行消失时引用随之级联删除，对方的东西一概不删；最坏多出一封草稿。
  - 用单独的表而不是 `drafts` 上的一列：要一起记下取用时的 `revision`，两个值同生同灭；邮件一侧可以用复合外键
    级联；`message_id` 做主键保证一封邮件只有一封草稿；草稿删除后这一行还要留着，表示"原邮件等着删除"。
- **没改就不上传**：`revision` 还是取用时的那个，原邮件就算草稿的副本。第一次改动照常上传，结算后在同一轮末尾
  删除原邮件，先上传后删除的顺序不变。
- **没改过就删除草稿只是放手**，原邮件重新列为其他客户端的草稿；写信窗口没动过就关闭走的就是这条路。改过之后
  删除、或发出（不论改没改），原邮件一起删：对用户来说是同一封。考虑过"没改过也删原邮件"：那样打开看一眼再关掉
  就得区分"关闭"和"丢弃"两种删除，引擎分不出来，而放手的结果只是回到打开之前。
- **Gmail 上删除时才找 UID**：按 `X-GM-MSGID` 在草稿标签邮箱里找，再走旧副本按 UID 删除的那条路。导入时不联网。
- **Edit 只在阅读栏显示这封草稿时出现**，样式和位置同本机草稿。会话视图（#556）之后阅读栏可以显示选中行所在会话
  的另一封邮件，按选中行判断会编辑用户没在看的那封。
- **留给后续**（#565 的第 3、4 点）：写了一半的收件人仍然拒绝整个导入；引文不拆出来。

## 方案

- `catmail-store`：迁移 `0004_draft_originals.sql`；`Drafts::source`（一封邮件是不是其他客户端的草稿，只在这里判断，`adopt` 自己也查）/ `adopt` / `taken_from` / `originals_due`，
  `STALE`、`on_server` 和 `Drafts::copies` 认这张表，`Drafts::delete` 对没改过的草稿放手；
  `Db::delete_draft_original` 放手并排队删除；设置备份不带这张表。
- `catmail-core`：导入搬到 `drafts/adopt.rs`，从解析结果到草稿内容、附件的转换是纯函数；返回
  `ImportedDraft { draft, created }`，同一封邮件再次导入返回已有的草稿。`draft_sync` 在每轮上传末尾处理到期的
  原邮件。
- `catmail-proto`：`parse_draft`（#539 原有）。
- `catmail-frontend`、`catmail-gui`：`ComposeFrom::ServerDraft`；`created_here` 取导入结果；
  `opened::server_draft`，Edit 用本机草稿的主按钮。
- 测试：store 单元测试（未改动不算 stale、到期与放手、一封邮件一封草稿）；`catmail-core/tests/drafts.rs`（未改动
  不上传、丢弃后原样、其他客户端重新保存的版本不被删除、没有 Message-ID、上传被拒、删除或发出带走原邮件、原邮件
  消失后照常上传、重复导入）；`tests/gmail.rs`（按 `X-GM-MSGID` 在草稿标签里删除）；`catmail-gui` 无头测试
  （Edit 打开写信窗口、没动过就关闭后恢复原样、Edit 只在显示草稿本身时出现）。
- 文档：`docs/architecture/sending.md`（新增"编辑其他客户端写的草稿"）、`gui.md`、`backup.md`。
- 审查后补的三处：`Db::delete_draft_original` 在写事务里重新读原邮件的位置（读到期列表和删除之间用户可能把它移出
  Drafts，那样只放手不删）；`parse_draft` 读同名的每一个收件人字段（`all_to` 等，`to()` 只读最后一个）；有 HTML 的
  草稿，纯文本从 HTML 生成而不取原邮件的 text/plain（编辑器只显示 HTML，不一致的纯文本会在没被看到的情况下发出）。
