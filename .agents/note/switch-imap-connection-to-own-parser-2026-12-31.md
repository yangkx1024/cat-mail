# IMAP 连接层换用自己的响应解析器

- Date: 2026-12-31
- Type: refactor

## Background

#598 的第二步。第一步（#599）把自己的解析器写了出来，连接层还在用 imap-proto，两个解析器只在测试里对照。这一步让连接层和会话层真正用上它。

用户能看到的变化：

- 服务器对某封邮件回 `INTERNALDATE NIL` 时，原来程序会 panic，现在这封邮件照常拉下来，只是没有收到日期。
- 服务器发来一类我们不读的响应（例如某个扩展的 `* XEXTENSION …`）时，原来只要 imap-proto 读不出来，LIST、SEARCH、EXAMINE 这些命令就报“不完整”；现在这类响应直接略过。
- 错误信息里的响应码更统一：错误信息都带着服务器写的响应码。例如 `NO [ALERT] Account exceeded limits`，原来显示 `Account exceeded limits`，现在显示 `[ALERT] Account exceeded limits`。原来留不留取决于 imap-proto 认不认识这个码。
- 取整封邮件时不再多复制一份。
- 附件文件名是原始字节（例如 GBK 的“报告.pdf”）时，BODYSTRUCTURE 里现在留着这些字节，按正文的字符集就能读出来。原来它们已经被换成 `U+FFFD`，只能靠另取 `.MIME` 邮件头。`.MIME` 这次往返这一步没有动。

## Decisions

- **类型直接用解析器的，不再包一层。** `connection.rs` 原来有自己的 `Data`（imap-proto 的 `Response`）和 `Code`（`Known` / `Other`），现在 `Response::data` 是 `Vec<Line>`，`codes` 是解析器的 `Code`。`body.rs`（把 imap-proto 的 BODYSTRUCTURE 换成 `MimeNode`）删掉，解析器直接给出 `MimeNode`。
- **不读的那一类响应不进 `Response::data`，也不算读不出来。** 只有我们读的那一类响应格式不对才计入 `skipped`。假服务器的“乱码行”因此不再是 `* GARBLED (((`（现在是一类不认识的响应，不代表“丢了一行”）：`Faults::garble` 保留被替换那一行是哪一类，只把后面弄坏（`* LIST (((`、`* 3 EXISTS (((`）；NOOP、APPEND、IDLE 里凭空多出的那一行是 `* 1 FETCH (((`。
- **搜索结果不能被悄悄弄丢。** 略过不认识的响应有一个后果：`* ESEARCH`（RFC 4731，搜索结果的另一种写法，我们从不请求）被略过后，搜索看起来什么都没找到，同步会把本地邮件当成已删除。所以 `ESEARCH` 算读不出来；`* SEARCH` 后面的括号只认 `(MODSEQ n)`。另外，邮箱不空而 `UID SEARCH ALL` 一个 UID 都没给时返回 `Incomplete`（main 上原来也没有这个检查）。放弃的方案：每次搜索都要求有一条 `* SEARCH`。按 Message-ID 查这类搜索本来就常常没有结果，而服务器没有结果时发不发这一行，没能确认。清点类的搜索（`ALL`、`UID *`、`UID <集合>`）和查找类分开核对，留给单独的 issue。
- **正文用 `Bytes`，不另分配。** `BODY[…]` 的 literal 是响应缓冲区的一段切片。`fetch_raw` 返回 `Vec<u8>` 时响应已经释放，缓冲区只剩这一个持有者，`Vec::from` 直接接管它，不再分配（字节在缓冲区里往前挪一次）。分帧时给 literal 之后的行尾多留了 64 字节，否则 30 MB 的缓冲区会为最后一个 `)` 翻倍。`fetch_parts` 一次取几个部分，各自复制：不复制的话一个小部分会占住整块缓冲区。放弃的方案：让 `Item` 借用缓冲区（生命周期要一路带到 `Response`，而 `Response` 要跨 `.await` 保存）。
- **给人看的文字由连接层决定。** 解析器的 `Text` 留着带响应码的原文和响应码之后的部分。错误信息（`Command`、`AuthFailed`、`Bye`）用原文，`[ALERT]`、`[OVERQUOTA]` 这类码对用户有用；问候语和 `BadCharset` 用响应码之后的部分。放弃的方案：解析器按“这个码有没有自己的变体”决定去不去掉（以后加一个变体就悄悄改了错误文字）；照 imap-proto 认识的那份名单决定（那份名单和我们无关）。
- **`Code::MessageLimit` 带回上限。** 第一步的清理里把它减成了只有 `last_uid`，但 `NO [MESSAGELIMIT 500]` 里的 500 是连接层要用的（按它重新分段）。现在是 `MessageLimit(Option<Limit>)`，`Limit` 里是上限和可选的 `last_uid`；数不合规时是 `None`，名字本身仍然说明服务器停了。
- **imap-proto 只留在测试里。** 它变成可选依赖，由 `parser-check` feature 打开；发布的程序不再链接它。对照改成由检查代码自己调 imap-proto。固定的那个 commit 遇到 `INTERNALDATE NIL` 会 panic，对照遇到这种响应就不比。删掉对照和 `[patch.crates-io]` 是第三步。

## Implementation

- `imap/connection.rs`：`parse` 调自己的解析器；`Step::Done` 带 `Text`；`run` 按响应码分出 `MessageLimit`、`BadCharset` 和普通拒绝；`track` 按 `Line` 匹配。读到的响应是 `Bytes`。
- `imap/session.rs`：所有用 imap-proto 类型的地方换成 `Line`、`Item`、`Code`。`LIST` 的属性是字符串，`selectable` 和 `special_use` 按名字比较，不分大小写。UID 集合是范围的列表。
- `imap/parse.rs`、`parse/fetch.rs`：`parse` 接收 `&Bytes`；`Item::Body` 的 `data` 是 `Bytes`；`Text` 的 `into_whole` 和 `after_code`；`Code::MessageLimit(Option<Limit>)`；`Item::Structure` 装箱（拉整个邮箱的 flags 时每项都小得多）。
- `imap/parse/check.rs`：自己调 imap-proto；`body.rs` 的换算搬到这里，只给对照用。
- `catmail-proto/Cargo.toml`：`imap-proto` 可选，`parser-check = ["dep:imap-proto"]`；加 `bytes`。
- `catmail-testkit`：`garbled` 和 `GARBLED`；新的故障 `no_internal_date`。
- 测试：`a_message_without_a_date_is_still_fetched`（假服务器）、`a_response_of_an_unknown_kind_is_passed_over`（连接层）、`a_body_is_not_copied_out_of_its_response`（解析器）；`noop_tracks_changes_flags_and_malformed_lines` 区分了不认识的响应和读不出来的 FETCH。
- `mime/structure.rs` 的测试 `names_in_raw_bytes_are_read_with_or_without_their_mime_headers`：原始字节和服务器自己换成 `U+FFFD` 的两种情况。
- 文档：`docs/architecture/protocol.md` 的“IMAP 库”重写，`architecture.md`、`labels.md`、`folders.md`、`bodies.md` 和 `AGENTS.md` 里提到 imap-proto 的地方更新。
