# Read raw attachment names from BODYSTRUCTURE

- Date: 2026-12-31
- Type: refactor

## Background

#598 的第四步。有的邮件程序把附件文件名直接用 GBK 之类的字节写进邮件头，例如 `name="报告.pdf"` 不按 RFC 2231 编码。大邮件按部分下载时，文件名来自 BODYSTRUCTURE。

用 imap-proto 时，BODYSTRUCTURE 里的字符串被按 UTF-8 有损转换，这些字节到手就成了 `U+FFFD`。所以当时对这样的部分另发一条 `BODY.PEEK[<section>.MIME]`，把原始的头取回来重读（#131）。

自己的解析器把参数值按原始字节留着（#600），这条往返已经没有必要：替身邮件的头照原始字节写出，文件名按正文的字符集读出来。#600 的测试已经确认不取 `.MIME` 也读得对，只是命令还在发。

## Decisions

- **整条往返删掉。** 留下它只对一种服务器有用：自己在 BODYSTRUCTURE 里把不是 UTF-8 的字节换成 `U+FFFD` 的。在六种服务器上放了同一封邮件（正文 GBK，附件名是原始 GBK 字节的 `报告.pdf`）看它们怎么发，没有一种这样做：

  | 服务器 | BODYSTRUCTURE 里的附件名 | 读出来 |
  |---|---|---|
  | Dovecot、163 | 原始字节，放在 literal 里 | `报告.pdf` |
  | QQ | `name` 是它自己转好的 UTF-8 encoded word，`filename` 是引号里的原始字节 | `报告.pdf` |
  | Gmail | 它自己转好的 UTF-8 encoded word | `报告.pdf` |
  | Outlook | 它自己包成 `=?gb2312?B?…?=` | `报告.pdf` |
  | iCloud | 每个字节当 Latin-1 再转成 UTF-8 | `±¨¸æ.pdf`（错的） |

  iCloud 的结果是错的，但和这次改动无关：里面没有 `U+FFFD`，以前也不会去取 `.MIME`。它的 `.MIME` 里原始字节还在，要修是另一件事。
- **假服务器改成和 Dovecot 一样发原始字节。** 它原来用 mail-parser 读出的文字拼 BODYSTRUCTURE，不是 UTF-8 的字节已经是 `U+FFFD`，等于模拟了一个替换字节的服务器；以前有 `.MIME` 兜着看不出来。
- 假服务器仍然回答 `BODY.PEEK[n.MIME]`：这是标准的 IMAP，只是客户端不再发。

## Implementation

- `catmail-proto`：删除 `Session::fetch_mime_headers`（`fetch_parts` 并回 `fetch_sections`）和 `MimeNode::garbled_sections`；`MimeNode::content` 和 `mime::content::extract` 去掉按 section 的头那个参数，文件名总是从这个部分自己的头重读。
- `catmail-core`：`body/mod.rs` 的 `mime_headers` 和 `Parts` 里的 `headers` 删除。
- `catmail-testkit`：`imap/mime.rs` 的 `as_written`，参数值含 `U+FFFD` 时从原始头里取字节，按 literal 发出。
- 测试：`names_in_raw_bytes_read_the_same_whole_or_in_parts` 现在断言按部分下载时不发 `.MIME` 且文件名是 `报告.pdf`；proto 的 `names_in_raw_bytes_are_read_in_the_charset_of_the_text`；testkit 的 `a_name_in_raw_bytes_is_passed_on_as_written`。Dovecot 测试里按部分下载的原始 GBK 附件名照旧通过。解析器测试 `a_name_in_raw_bytes_as_servers_hand_it_back` 用的就是上表各服务器实际发回的 BODYSTRUCTURE。
