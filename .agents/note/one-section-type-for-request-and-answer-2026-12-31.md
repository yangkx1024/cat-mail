# BODY[…] 的 section：请求和答复用同一个类型

- Date: 2026-12-31
- Type: refactor

## Background

取邮件的某个部分时，请求和答复原来是两套写法（#602）。例如取 `1.2`：调用方传字符串 `"1.2"`，`Session` 检查后拼成 `BODY.PEEK[1.2]`；答复由解析器读成数字列表 `[1, 2]`，再拼回 `"1.2"` 和请求的字符串比。"什么是合法的 section"因此有两处定义。

另外，拉摘要和 `latest_senders` 请求的是邮件头，却把答复里任何一个 `BODY[…]` 都当成邮件头。

现在没有已知的错，这是为了以后改一处时别处不会漏掉。

## Decisions

- **部分的编号做成 `catmail-types` 的 `PartPath`，一路用到存储层。** issue 里留的问题是只在 `catmail-proto` 内部用，还是用到 `catmail-core`。选了后者并且再往下一层：编号从 BODYSTRUCTURE 算出来，存进 `attachments.part_section`，下载附件时再交回 `fetch_sections`，整条路上是同一个类型。只在 `catmail-proto` 内部用的话，`catmail-core` 和存储层手里还是字符串，仍然是两套。放在 `catmail-types` 是因为存储层不能依赖 `catmail-proto`；数据库里的列没变，读出来时检查，和 `BlobHash` 一样。
- **`PartPath` 里面存的是文字，不是数字列表。** 它的用处是做键、写进命令和数据库，都要文字；排序、哈希和以前的字符串一样，所以取正文部分的顺序和内容指纹都不变。只接受从 1 起、不带符号和前导零的数字（`01`、`0`、`1.` 都不行），这样一个部分只有一种写法，按文字比较就是按部分比较。
- **`Section`（`PartPath` 加种类）留在 `catmail-proto` 内部。** 外面只取"某个部分的内容"，用不到 `.MIME`、`HEADER` 这些种类。
- **邮件头的请求也从 `Section` 写出来。** `HEADER.FIELDS (…)` 里的字段名不进 `Section`：答复只要看种类是邮件头就够了，解析器本来也不留字段名。
- **读答复时只取请求的那种。** 拉摘要和 `latest_senders` 现在只认 `BODY[HEADER…]`。服务器对邮件头的请求回了别的 section 的话，这封邮件算缺邮件头，和没回一样。 `fetch_sections` 只返回请求过的部分，答复里多出来的不进结果。
- **没有的类型不加。** 没有给"整封原文"单独的类型，`Section` 的默认值就是它。

## Implementation

- `crates/catmail-types/src/part.rs`：`PartPath`，`children()` 给出下一层的编号，`FromStr` 做检查。
- `crates/catmail-proto/src/imap/parse/fetch.rs`：`Section` 用 `PartPath`，加了 `peek()`、`peek_header_fields()` 和 `Display`；解析时编号部分交给 `PartPath` 检查。比以前严格的地方：`BODY[0]`、`BODY[1MIME]` 这类不合语法的 section 现在读不出来，按坏掉的一项跳过。
- `crates/catmail-proto/src/imap/session.rs`：`fetch_raw`、`fetch_sections`、拉摘要、`latest_senders` 都由 `Section` 写请求、和答复比较；`part()` 删了。`fetch_sections` 的参数和结果的键是 `PartPath`。
- `crates/catmail-proto/src/mime/`：`MimeNode::text_sections`、`MimeNode::content`、`Part::section` 用 `PartPath`，编号由 `children()` 算。
- `crates/catmail-store/src/messages/`：`NewAttachment`、`AttachmentSource` 的 `section` 是 `PartPath`。
- 测试：`PartPath` 的检查和编号；解析器对不合语法的 section、请求写出去再读回来相等；摘要不把别的 section 当邮件头。
- `docs/architecture/protocol.md` 的"IMAP 库"记了这个类型。
