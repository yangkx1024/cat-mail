# Delete Gmail mail for good through Trash

- Date: 2027-01-02
- Type: fix

## Background

#624。在 Gmail 账户上永久删除一封不在已删除里的邮件，本地这封立刻没了，下次同步它又回来。

例子：`catmail rm --permanent <收件箱里的一封>`。引擎在"所有邮件"（这封邮件在服务器上的位置）里发
`UID STORE 1 +FLAGS.SILENT (\Deleted)` 和 `UID EXPUNGE 1`。

2027-01-02 在真实 Gmail 上试过：两条命令都回 `OK`，但标志没有加上，邮件原样留在"所有邮件"和收件箱里。
垃圾邮件和已删除里同样的两条命令能彻底删掉。结果记在 `docs/architecture/labels.md` 的验证结果里。
只看答复分不出成败，所以待办操作记为成功。

桌面应用也会走到：删除一封邮件（本地搬到已删除，移动还在排队），马上在已删除里再删一次。引擎原来把那条
还没做的移动改成"在原处删除"，原处就是"所有邮件"。

## Decisions

- **拆成两条操作**：一条到已删除的移动，一条等它的删除（`after_op`）。移动做完后删除改指已删除里的新
  UID，同一次回放里接着做。这和标签改动等移动用的是同一套办法，没有加新的列。
- 没有选"拒绝这种删除、提示先删到已删除"：桌面应用那条路上用户就是在已删除里删的，没有理由拒绝。
- 没有选"一条删除操作，回放时连发 MOVE 和 EXPUNGE"：两步之间断线时，重来只看到原来的 UID 已经不在，
  分不清是删掉了还是只移走了。两条操作各自重试、各自失败。
- **移动被拒绝时，等它的删除一起失败**。不然它会在"所有邮件"里回放，什么也没删却记为成功。
- **已删除对 IMAP 隐藏时拒绝这次删除**，本地不变。没有地方能删，装作删了只会让邮件在下次同步时回来。
- 已经在去已删除或垃圾邮件路上的移动留着不动（两处都能删）。一条移回"所有邮件"、还没做的移动，回放时
  本来不问服务器就了结，这里改成去已删除。
- 只对 Gmail 模式的账户这样做。别的服务器上带 `\All` 的文件夹是普通文件夹。

## Implementation

- `catmail-types`：`DeletePath::of(folders, 服务器上的位置)`，给出在原处删、经过已删除、还是没有地方删。
- `catmail-store`，`ops/local.rs`：`delete_messages` 按 `DeletePath` 排操作，两步的那种在
  `delete_through` 里。`ops/replay.rs`：`fail_waiting` 连等着的删除一起标为失败；`fail` 现在分得出
  "没有标为失败"和"标了、但邮件行已经删掉"，这样被删邮件的移动被拒绝时也会带上等它的操作。
- `catmail-testkit`：Gmail 模式的"所有邮件"不接受 `\Deleted`（回 `OK`，标志不加），所以那里的
  `EXPUNGE` 什么也不删。
- 测试：`catmail-core/tests/gmail.rs` 的 `deleting_for_good_outside_trash_goes_through_trash` 和
  `deleted_for_good_in_trash_before_it_got_there_it_is_moved_first`（没有这次修复时都失败：引擎发的是
  "所有邮件"里的 `STORE` 和 `EXPUNGE`）；存储层在 `ops/local.rs`、`ops/replay.rs` 里有排队、改指、
  一起失败和没有已删除时拒绝的测试；`DeletePath` 的测试在 `folder.rs`。
