# Fix iCloud attachment names read as Latin-1

- Date: 2026-12-31
- Type: fix

## Background

#605。iCloud 上一封按部分下载的大邮件，附件名是未编码的原始字节时显示成乱码：GBK 的 `报告.pdf` 显示成 `±¨¸æ.pdf`。

原因在 iCloud：它在 BODYSTRUCTURE 里把每个字节当成一个 Latin-1 字符，再用 UTF-8 发出来。到手的是合法的 UTF-8，没有 `U+FFFD`，结构里也没有任何东西说明它被改过，所以我们照原样用了。别的服务器发原始字节或者自己转成 encoded word，都读得对。整封下载的小邮件不受影响。

## Decisions

- **从名字本身还原，不多发命令。** 名字全是 ASCII 和 `U+0080`–`U+00FF` 之间的字符时，把每个字符还原成一个字节。这些字节是合法的 UTF-8，或者能用正文的字符集（和读原始字节的文件名同一套线索）完整解码，就认为名字是被改过的。两样都不成就保持原样。
- **不取 `.MIME`。** iCloud 的 `BODY.PEEK[<section>.MIME]` 里原始字节还在，但要多一条命令，而且“什么时候去取”还是得靠上面这条判断。
- **不限定在 iCloud。** 我们没有认 iCloud 的办法，要加就得按问候语判断，再把结果一路传到解析正文的地方。误改的条件很窄：附件名只含这一段的字符，正文是 GBK 之类的字符集，还原出的字节恰好又能按它解码（`Ärger.pdf` 会，`é.pdf` 不会）。
- **单字节的字符集不用。** windows-1251、KOI8-R 这类几乎什么字节都解得通，“能完整解码”说明不了名字被改过：正文是 windows-1251 时，没被改过的 `café.pdf` 会变成 `cafй.pdf`，而且在所有服务器上都会。只用 GBK、Big5、Shift_JIS 这类多字节的，它们对字节有要求。代价是 iCloud 上用单字节字符集的原始字节写的附件名仍然是乱码，和修之前一样。
- **还原出合法 UTF-8 的也算。** 名字是 `æŠ¥å‘Š.pdf` 这种样子时，几乎可以肯定是 UTF-8 字节被当成了 Latin-1。iCloud 对原始 UTF-8 的名字是否也这样改没有实测过；加上这一条不增加误改。
- **不升 `CONTENT_VERSION`。** 重算要原文，按部分下载的邮件没有原文。已经下载过的这类邮件保持原来的名字。

## Implementation

- `catmail-proto` 的 `mime/structure.rs`：`written_name` 做上面的判断，返回解码出来的名字；`write_params` 写替身邮件的头时，`name` 和 `filename` 写的是这个名字。头里已经是读对了的 UTF-8，后面不用再按字符集重读一遍。写替身邮件要带的东西多了一样（正文的字符集），收进了 `StandIn`。
- 测试：`a_name_the_server_read_as_latin1_is_read_in_the_charset_of_the_text`、`a_name_in_latin1_characters_is_kept_when_it_reads_no_other_way`、`a_charset_that_reads_any_bytes_tells_nothing_about_a_name`；解析器测试 `a_name_in_raw_bytes_as_servers_hand_it_back` 里 iCloud 实际发回的那条 BODYSTRUCTURE 现在读出 `报告.pdf`。
- 文档：`docs/architecture/bodies.md` 的“原始字节的邮件头”。
