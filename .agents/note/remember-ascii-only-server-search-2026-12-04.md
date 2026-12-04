# 记住只搜 ASCII 的服务器（Exchange）

- 日期：2026-12-04
- 类型：功能

## 背景

#463：Exchange（含 Outlook.com）的 IMAP SEARCH 只接受 US-ASCII，带 `CHARSET UTF-8` 的搜索回
`NO [BADCHARSET (US-ASCII)]`。原来这只是一次普通的拒绝：本地结果照常显示，没有报错，但每次含中文的搜索、每次规则预览都还要
EXAMINE 一次、被拒一次。issue 里说的到达时的规则已经由 #459 改为先取正文、查本地，不再问服务器；规则的预览和应用遇到拒绝也
已经只用本地结果，所以剩下的只是白问的这两个来回，以及代码里缺少"为什么不能退回 US-ASCII"的说明。

## 决策

- 凭 `BADCHARSET` 这个标准响应码认，不凭问候语认 Exchange：别的服务器这样回答也适用，问候语可能变。
- 只记在 `SearchSlot`（引擎运行期间），不存进数据库：和"无视文字"一样是搜索发现的，不是问候语认出来的，引擎重启后多问一次
  就能再发现。
- 只含 ASCII 的搜索照常问，连接照常保留。
- 不退回不带 CHARSET 或声明 US-ASCII：Exchange 会答空，规则会把"搜不到"当成"确认不含"。
- 界面不单独提示：Coremail 不能按文字搜也没有提示，本地结果照常显示。Graph `$search` 维持 issue 的结论，先不做。

## 方案

- `catmail-proto`：新增 `imap::Error::BadCharset`（不致命，kind 为 Refused），由 `connection.rs` 从 tagged NO 的
  `BADCHARSET` 响应码映射；新增 `imap::needs_charset`，`search_text_command` 旁注明不能退回 US-ASCII 的原因。
- `catmail-core`：`SearchSlot` 的 `unsearchable: bool` 换成 `Searches`（`Any` / `Ascii` / `Nothing`，只升不降）；
  `Held::may_ask` 改为接收要搜的词；`search.rs` 新增 `Searched::AsciiOnly`，记一行带服务器原话的 info 日志。
- 文档：`storage.md` 的"问服务器"、`rules.md` 的预览一段、`logging.md` 的搜索日志。
- 测试：proto 的 `a_server_refusing_utf_8_refuses_only_the_search`；core 的 `a_server_refusing_the_charset_adds_nothing`
  加上"第二次中文搜索不发命令"（不改 core 时失败），`sync::rules::rule_previews_go_without_a_server_refusing_the_charset`
  （中文"包含 / 不包含"只看本地，服务器只被问一次，英文照常问）。
