# MCP 工具的失败带上结构化的类别

- 日期：2026-12-04
- 类型：重构

## 背景

Issue #461。工具的失败是 `Failed(String)`，文字以类别开头（`not_found: no message 12`），二十来处手写前缀。日志的
结果（`logged_outcome`）把文字在第一个 `:` 处切开、按 `ErrorKind` 解析：哪一处拼错类别或漏了冒号，日志就悄悄退化成
`failed`，没有测试会发现。

## 决策

- `Failed { kind, text }`，字段私有，只能经构造函数造（`invalid`、`not_found`、`over_limit`、`internal`、`declined`、
  `cannot_ask`，以及 `From<catmail_core::Error>`）。类别是 `FailedKind`，不直接用 `ErrorKind`：发信的 `declined`、
  `cannot_ask` 不是引擎的类别。以前它们解析不出来，日志只记 `failed`，现在记 `failed: declined`。
- 类别放进结果的 `_meta`（`net.yangkx.catmail/error_kind`），不放 `structured_content`：有 `outputSchema` 的工具，
  结构化输出应当符合它。`_meta` 会随响应发给客户端，没有在返回前摘掉：客户端可以不读文字就知道类别，也省得
  `call_tool` 为日志改写结果。
- `Failed` 不再实现 `IntoContents`（那只能给出文字），改为实现 `IntoCallToolResult`。
- `logged_outcome` 读到的类别仍要是认得的（`FailedKind::named`）才记，与参数一样按留下的写。

## 方案

`crates/catmail-mcp/src/tools/mod.rs`：`FailedKind`、`KIND_META`、`Failed` 的构造函数和 `into_result`；各工具文件里
手写的前缀换成构造函数。给 agent 的文字照旧是 `<类别>: <说明>`，工具快照不变。

测试：`a_failure_says_its_kind_beside_its_text`（每个构造函数的文字、`_meta` 和日志；`_meta` 里不认得的类别和没有
`_meta` 都记 `failed`），发信的两条测试核对 `_meta`；`how_a_change_went_is_logged_as_its_kind` 照旧通过。
`docs/architecture/mcp.md` 加“失败带着类别”，日志结果的说明不再说从文字开头解析。
