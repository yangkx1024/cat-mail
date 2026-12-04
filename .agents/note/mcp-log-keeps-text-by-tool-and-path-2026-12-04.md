# MCP 日志按工具和参数路径决定留下哪些文字

- 日期：2026-12-04
- 类型：重构

## 背景

Issue #460。MCP 的改动日志把参数里的文字换成字数，只按键名留下 `from`、`to`、`cc`、`bcc`、`name`，任何深度都算。
#459 的规则工具因此把 `criteria.from` / `criteria.to`（规则要找的人，是用户邮件的内容）原样记了下来，当时在
`redacted` 里给 `criteria` 开了例外，又把顶层的 `name` 排除在外。按结构打补丁：下一个在嵌套里用 `to`、`name` 的
工具还会漏。

## 决策

- 按“工具 + 路径”放行（`tools::kept`），而不是只按路径。只按路径分不清两个顶层的 `name`：规则的名字不该留，
  而 `attach` 的 `FileIn` 是 `#[serde(flatten)]`，文件名就在顶层。#459 排除顶层 `name` 时把 `attach` 的文件名也
  变成了字数，这次恢复。没列出的工具什么都不留，以后的工具有个顶层的 `to` 也不会自动进日志。
- 路径表手写在 `logged` 旁边，没有做成参数结构上的标注：要留的只有四个工具的几个字段，表本身就是日志留什么的
  说明。手写的表会和参数脱节，所以加一条测试拿工具快照核对。

## 方案

`crates/catmail-mcp/src/tools/mod.rs`：`kept(tool)` 给出每个工具留下的路径（数组的元素算在数组的路径上），
`logged(tool, arguments)` 沿路径往下走，其余文字一律记字数；去掉 `criteria` 的例外和 `whom` 参数。

测试：`whom_a_rule_looks_for_is_not_logged` 保留并补上“把草稿的参数给规则工具也不留”；新增
`a_recipient_s_key_elsewhere_is_left_out_of_the_log`（嵌套在别处的 `to` / `name` / `from`、不留文字的工具）和
`what_the_log_keeps_is_text_the_tools_take`（每条路径在快照的 `inputSchema` 里是字符串，只读工具不留）。
`docs/architecture/mcp.md` 的“改动的日志”改成按工具列出。
