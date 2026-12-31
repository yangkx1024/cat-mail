# 加上自己的 IMAP 响应解析器，先和 imap-proto 对照

- Date: 2026-12-31
- Type: feature

## Background

IMAP 响应由 imap-proto 解析。它的 0.18.0 没有发版的时间表（djc/imap-proto#218），我们一直用 git 上固定的一个 commit。这个 commit 遇到 `INTERNALDATE NIL` 会 panic，而每次拉邮件摘要都请求 `INTERNALDATE`。它还把 BODYSTRUCTURE 里的字符串按 UTF-8 有损转换，不是 UTF-8 的附件文件名因此要多发一次请求重读。

#598 决定自己写响应解析器，分四步。这是第一步：解析器写出来并验证，连接层还用 imap-proto，行为不变。

## Decisions

- **只读用得到的。** 例如服务器发来 `* NAMESPACE …`，我们从不用它，解析器读成 `Line::Other`，不去解析里面的内容。FETCH 里 `ENVELOPE`、`EMAILID` 这些没请求的项整个跳过。这样语法只有 imap-proto 的一小部分，新扩展的响应也不会让解析失败。
- **坏掉的一项只丢这一项。** 例如 `* 1 FETCH (UID 2 BODYSTRUCTURE ("TEXT" oops) FLAGS (\Seen))` 读出 UID 和 FLAGS，没有 BODYSTRUCTURE。会话层本来就要求请求过的项都在，缺了就报不完整，所以不会把坏数据当成完整的。括号配不平、跳不过去时才放弃整条响应。
- **类型按我们的用法定，不照搬 imap-proto。** BODYSTRUCTURE 直接读成 `MimeNode`，字符串是原始字节；附带的邮件（`message/rfc822`）里面的结构不展开，只跳过。响应码只有用得到的几个有自己的变体，其余按名字记下。状态响应的文字同时留着带响应码的原文，因为问候语要看响应码后面的部分，而错误信息现在带着 imap-proto 不认识的响应码。
- **不用 nom，手写游标。** 响应已经由分帧切成完整的一条，不需要流式解析。游标不按下标取字节，跳过嵌套括号时只计数不递归，multipart 嵌套限 32 层。
- **验证靠对照，不只靠单元测试。** 测试构建里连接层把每条响应同时交给两个解析器，imap-proto 读得出来而我们读得不一样就 panic。这样现有的假服务器测试和 Dovecot 测试全都在检查新解析器。imap-proto 读不出来的，我们可以多读，不比较。
- **没有做 cargo-fuzz。** 它要 nightly 和工作区外的一个 crate。换成测试里的做法：语料里每条响应在每个位置截断、每个字节换成一组特殊字节，解析器不能 panic。开发时另外把这些损坏的输入也拿去和 imap-proto 对照过一轮，据此改了三处（`~` 开头的词、响应码参数里括号内的 `]`、项名里的方括号）；剩下的分歧都是 imap-proto 把乱码碰巧读成"未知项"的情况。这一轮里 imap-proto 的 panic 只有 `INTERNALDATE NIL` 一种。
- **解析器只在测试构建里编译**（`cfg(test)` 或 `parser-check` feature）。正式构建里还没人用它，编进去只会是无用代码。第二步接上连接层时去掉这个条件。

## Implementation

- `crates/catmail-proto/src/imap/parse.rs`：`Line`、`Text`、`Code`、`Listed`，状态响应、响应码、`LIST`、`STATUS`、`SEARCH`、`VANISHED`。
- `parse/reader.rs`：游标，数字、带引号的字符串、literal、括号列表、跳过任意一个值。
- `parse/fetch.rs`：FETCH 的项和 `BODY[…]` 的 section。
- `parse/structure.rs`：BODYSTRUCTURE。
- `parse/check.rs`：把 imap-proto 的结果换算成我们的类型再比较；`connection.rs` 的 `parse` 在测试构建里调用它。
- `parse/corpus.rs`：对照用的响应，大部分是 imap-proto 测试里的输入（MIT OR Apache-2.0），加上我们的命令会收到的。
- `catmail-proto` 加了 `parser-check` feature；它自己的集成测试和 `catmail-core` 的测试打开它。
- 和 imap-proto 有意不同的地方，都有测试：不带 `IMAP4rev1` 的 CAPABILITY、`INTERNALDATE NIL`、`STATUS` 里扩展的属性、`LIST` 和 `SEARCH` 后面的扩展数据、用 literal 发来的 Gmail 标签、带引号字符串里单独的反斜杠、没有子部分的 multipart、`LSUB`（imap-proto 当成 `LIST`）。
- `docs/architecture/protocol.md` 的"IMAP 库"记了现状。
