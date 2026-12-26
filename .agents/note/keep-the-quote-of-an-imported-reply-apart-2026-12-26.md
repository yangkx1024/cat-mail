# 导入其他客户端的回复草稿时，把引文单独存

- Date: 2026-12-26
- Type: feature

## Background

#565 的第 4 点。#539 合并后，其他客户端写的草稿可以在 catmail 里编辑，但整封邮件的 HTML 都进了可编辑正文。
编辑器的 schema 表达不了表格、颜色，正文第一次改动时引文被压平，上传后还会替换服务器上的原稿：对一封"回复到
一半"的草稿，这是不可逆的内容损失。本机写的回复没有这个问题，引文从 #303 起就和正文分开存。

## Decisions

- **拆的位置沿用读信区折叠引文的判断。** `catmail_html::split_trailing_quote` 和 `fold_trailing_quote` 共用
  `Outline::fold`：末尾最外层的引用，连同前面的署名行；没有署名行、引用后面还有显示出来的文字都不拆。不另写
  一套规则，两处对"什么算引文"的看法不会分叉。
- **前面什么都没写也拆。** 折叠要求引文前有正文，是怕把整封信藏起来；这里引文照样显示在写信窗口的引文栏里，
  拆错的代价只是要点"在引文里回复"才能改那段文字。刚点了回复还没写字的草稿正是最常见的情况。这时正文是空的：
  原来包着引文的空元素（Gmail 的 `gmail_quote` 外层）不算写了东西，由 `split_trailing_quote` 判断。判断看的是
  引文之外有没有文字或图片，不看它显示不显示：被样式表藏起来的文字也是写下的内容，要留着，否则只改主题再保存
  就把它丢了。
- **只拆回复**（有 `In-Reply-To` 或 `References`；读信区折叠只看 `References`，这里放宽一点，草稿常常只写了
  `In-Reply-To`）。**纯文本草稿不拆**：编辑器保留 `>` 行，
  没有东西会丢。
- **新的引文头 `QuoteHead::Verbatim`，不把署名行解析成 `Attribution`。** 对方客户端的署名是任意语言的一行
  文字，拆成发件人和时间既不可靠，重新拼出来也不是原样。`Verbatim` 没有数据：署名行和 `<blockquote>` 都留在
  引文的 HTML 里，发出时原样接在正文下面，不加我们的署名和引用标记。考虑过给 `Reply` 加一个"原文署名"字段：
  还得假设引文一定是"一行署名加一个 blockquote"（Apple Mail 把署名写在引用里面），放弃。
- **拆完两边显示的内容和原来一样**（审查后改的，原先样式表只跟引文走、引文只取署名行到引用结束那一段）：
  - 样式表两边各留一份。它的规则可能藏起正文里的一段（`display:none`），拿走之后那段文字会出现在纯文本和
    上传的 HTML 里；引文那份发出时照常限定在 `.catmail-original` 里。编辑器自己忽略样式表。
  - 引文外面套着它原来所在元素的副本（起止标签从原文按位置取）。否则 Gmail 的 `gmail_quote` 外层上的方向、
    颜色丢了，样式表里认这个 class 的选择器也不再匹配。
  - 引文后面还有图片时不拆。折叠把它留在原处；拆开的话它会接到正文末尾、跑到引文上面，去掉引文后还留着。
- 写信窗口的引文栏对 `Verbatim` 显示 "Quoted text"（署名在引文里面，不在栏上重复）。

## Implementation

- `catmail-html`（`quotes.rs`）：`split_trailing_quote`，返回（正文，引文）。
- `catmail-types`（`draft.rs`）：`QuoteHead::Verbatim`；`Quote::as_text` 原样输出文字。JSON 是 `"verbatim"`，
  `drafts.quote_head` 不需要迁移。
- `catmail-proto`（`mime/build.rs`）：`quote_html` 对 `Verbatim` 不写头、不包 `<blockquote>`。
- `catmail-core`（`drafts/adopt.rs`）：`body_and_quote`。
- `catmail-frontend`：`quote_heading`、`quote_to_html`（在引文里回复）认 `Verbatim`；四种语言加
  `composer.quoted_text`。
- 文档：`sending.md`、`gui.md`。
- 测试：各 crate 的单元测试（拆分、文字、JSON、发出的 HTML、在引文里回复、store 往返）；core 集成测试
  `the_quote_of_an_imported_reply_is_uploaded_as_it_was_written`（导入、改标题、上传的邮件里表格原样在）；
  界面测试 `the_quote_of_a_server_draft_is_kept_apart_in_the_composer`。
