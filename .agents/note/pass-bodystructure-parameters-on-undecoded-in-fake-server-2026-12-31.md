# Pass BODYSTRUCTURE parameters on undecoded in the fake server

- Date: 2026-12-31
- Type: refactor

## Background

#607。只改测试用的假服务器，程序本身没有变化。

假服务器拼 BODYSTRUCTURE 时，参数值用的是 mail-parser 解码之后的文字。例如邮件头里写的是：

```
Content-Disposition: attachment; filename*=utf-8''%E8%A7%86%E9%A2%91.mp4
```

假服务器发出去的是解码好的 `("filename" "视频.mp4")`。Dovecot 不解码，原样发 `("filename*" "utf-8''%E8%A7%86%E9%A2%91.mp4")`，由客户端自己读。

结果是：客户端读“BODYSTRUCTURE 里没解码的参数”的那段代码，假服务器的测试走不到。它只有解析器的单元测试和 Dovecot 测试覆盖，而 Dovecot 测试只在 Linux 的 CI 上跑。

## Decisions

- **参数从原始的邮件头里读，原样发出。** encoded word、`filename*`、不是 UTF-8 的字节都不解码。只去掉引号、引号里的转义和折行，这三样是邮件头的写法，不是值的一部分。
- **照着 Dovecot，但被切成几段的参数不合并。** `filename*0*=…; filename*1*=…` 这种写法，Dovecot 会合并成一个 `filename*`；假服务器照原样发两个。真实服务器的做法本来就不一致（见 #606 的实测表），客户端两种都读得出来，不合并可以少写一段代码。
- **类型和子类型仍然用 mail-parser 读出的。** 它们没有编码的问题。
- #606 加的 `as_written` 删掉：它只在值里有 `U+FFFD` 时回头去原始头里找字节，现在所有参数都从原始头里读。

## Implementation

- `crates/catmail-testkit/src/imap/mime.rs`：新的 `parameters` 把 Content-Type 或 Content-Disposition 的值拆成参数；`list` 用 mail-parser 的 `raw_value` 取这个头的原始字节。值是单行 ASCII 时发 quoted string，否则发 literal。
- 现有的假服务器测试全部照旧通过，没有哪个测试的期望需要改。
- 新测试：testkit 的 `encoded_parameters_are_passed_on_undecoded` 和 `parameters_are_split_as_the_header_writes_them`；`catmail-core` 的 `encoded_names_read_the_same_whole_or_in_parts`（encoded word、`filename*`、切成两段的 `filename*0*`，整封下载和按部分下载读出的文件名相同）。
- `docs/architecture/testing.md` 里假服务器的说明加了这一点。
