# EXAMINE 的答复缺一行时，报“答复不完整”

- Date: 2026-12-31
- Type: fix

## Background

打开文件夹时，服务器回了 `OK`，但答复里没有 `* n EXISTS`，或没有 `UIDVALIDITY`。这时我们报的是“命令被拒绝”，消息是“EXAMINE failed: the server sent no EXISTS for …”。

服务器其实没有拒绝，是答复缺了一块。别的命令遇到同样的情况（LIST 里没有 INBOX、FETCH 少了请求的项、SEARCH 没有 `* SEARCH`）报的都是“答复不完整”。`EXISTS` 那一行格式坏了时，EXAMINE 自己报的也是“答复不完整”，只有整行不见时不一样。

目前没有因此出错的地方：两种错误都不断开连接，引擎对它们的处理相同。但有的代码把“被拒绝”当作服务器的明确表态。例如上传草稿时，被拒绝表示服务器什么都没存，答复不完整表示可能存了、要去查。以后 EXAMINE 的调用方照这个约定写，就会把“答复丢了”当成“服务器不让打开”。来自 #609。

## Decisions

- **缺 `EXISTS` 或 `UIDVALIDITY` 都报“答复不完整”**，和这一行格式坏了时一致。SELECT 走的是同一段代码，一起改了。
- **STATUS 不改。** #609 里还有一条：`* STATUS` 这一行丢了，和服务器本来就不给这两个字段（网易）看起来一样。唯一的调用方在字段为空时会改为打开目标文件夹，结果是对的。要区分就得多返回一个“这一行来没来”，现在没有人用。只在文档注释里写明了这一点。

## Implementation

- `crates/catmail-proto/src/imap/session.rs`：`open` 里缺 `UIDVALIDITY` 或 `EXISTS` 时返回 `Error::Incomplete`，不再是 `Error::Command`；`status` 的文档注释补了一句。
- `crates/catmail-proto/tests/imap_session.rs`：`examine_requires_a_complete_answer` 原来断言去掉这两行时是 `Error::Command`，现在三种情况都断言 `Error::Incomplete("EXAMINE")`。
