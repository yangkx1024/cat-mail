# Hand unfinished recipients of an imported draft to the composer

- Date: 2026-12-26
- Type: feature

## Background

#565 第 3 点。别的客户端是边写边存草稿的，草稿里常有还没写完的收件人，比如 `To: bob`、`To: bob <`、
`Cc: dave@`。以前只要有一个这样的收件人，这封草稿就不能在这里打开编辑。而写了一半的草稿，恰恰是最需要
接着写的。

## Decisions

**1. 没写完的收件人放进收件人输入框，让用户接着打。**

例如原草稿是 `To: carol@example.com, bob`，输入框里就是 `carol@example.com, bob`。本地草稿只存完整的地址
（`carol@example.com`）。

- 没有把没写完的收件人存进本地草稿：草稿的收件人在各处（发信、MCP、CLI）都被当成能直接发信的地址，为这一种
  情况改数据库和所有用到的地方不值得。
- 没有直接丢掉：悄悄少一个收件人，比打不开更糟。

**2. 没写完的收件人每次打开草稿时从原草稿里现读，而不是只在第一次打开时给一次。**

第一版只在第一次打开时给一次。审查发现的问题：窗口开着、什么都没改时程序意外退出，本地草稿留了下来，但里面
没有没写完的收件人；下次打开只看到完整的地址，用户一改，新草稿就把服务器上的原草稿替换掉，没写完的收件人
悄悄没了。

现在只要本地草稿还没改过，每次打开都从服务器上那封原草稿的邮件头里读。代价是每次打开多读一次原草稿（已经
下载在本地，只解析邮件头）。

**3. 只看不改，可以直接关窗口。**

写信窗口原来的规则是：收件人栏里有不合法的内容就不让关，因为关了会丢掉用户打的字。但这种草稿一打开，收件人
栏就不合法，而用户什么都没打。所以改成：什么都没改过就可以关；改过之后规则照旧。

**4. 删掉没写完的收件人也算一次修改，要保存。**

审查发现的问题：用户只删掉 `bob`，输入框里剩下的地址和本地草稿存的一模一样，程序认为没变化就不保存。结果
下次打开，`bob` 又从原草稿里读回来了，服务器上的草稿也没改。现在这种情况会保存一次。

**5. 没写完的文字不能不经用户确认就变成收件人。**

这一条审查了三轮才改对，原因在设计上：没写完的文字是别的客户端写的，放进输入框以后，输入框会把里面的文字
重新当成地址列表来读。于是这段文字的某一部分，可能在用户改了旁边的内容之后变成收件人，而用户从没确认过它。
前三轮每次只堵住了一种情况：

- 文字本身就是一个完整地址；
- 文字里有引号，把旁边的地址和它连成了一个；
- 文字里有逗号，被拆成了两个收件人，用户补完后一个，前一个跟着生效。

最后定下一条规则：**每个没写完的收件人，在输入框里只占一段（逗号隔开的一段），而且这一段一定不是合法地址。**
用户不动手改这一段，整栏就发不出去。做法：

- 把文字里的逗号、分号、引号、反斜杠、尖括号换成空格。它就不会被拆成几个收件人，也不会和旁边的地址连起来。
- 文字本身恰好是完整地址时，在后面加上 `<>`（`bob@example.com <>`）。用户删掉 `<>` 才算确认。

测试检查的就是这条规则本身（十几种输入，每一种都只占一段、都不是合法地址），而不是逐个列举出问题的方式。

考虑过但没选的做法：

- 没写完的文字不放进输入框，在收件人栏下面单独列出来，让用户自己重打。这样从根本上不会被误读，但要加界面，
  还要记"用户处理过没有"，而且 `To: bob` 这种最常见的情况，接着打最顺手。
- 文字本身是完整地址时直接当成收件人。试过，被否了：用户没确认就能发出去。

**6. 已知的限制，接受。**

用户改了别的内容之后，新草稿上传并替换原草稿，新草稿里没有那些没写完的收件人，它们只在窗口的输入框里。程序
恰好在这之后意外退出，它们就丢了。这和用户自己打了一半的地址遇到意外退出是一样的。

## Implementation

- `catmail-proto`：解析原草稿的收件人时，没有地址的那一个不再让整封草稿解析失败，而是留下它的文字
  （`draft_addresses`、`DraftRecipients`）。`parse_draft_recipients` 只读邮件头里的收件人。
- `catmail-store`：`Drafts::unchanged_original` 查本地草稿是否还没改过，没改过就给出它对应的原草稿。
- `catmail-core`：`drafts/adopt.rs` 把收件人分成"能发信的地址"和"没写完的文字"，并按第 5 条处理文字
  （`recipients`、`unfinished_entry`、`unsendable_entry`）。新接口 `MailClient::unfinished_recipients`。
- `catmail-frontend`：打开草稿时读一次没写完的收件人，拼出三个输入框的文字（`Opening::recipients`）；有
  没写完的收件人时光标放在收件人栏；关窗口和保存的规则在 `Lifecycle` 里。
- `catmail-gui`：用 `Opening::recipients` 填三个输入框。
- 测试：
  - proto：`a_recipient_that_isnt_written_out_yet_is_kept_as_text`
  - store：在 `a_draft_taken_from_a_message_isnt_uploaded_until_it_changes` 里加了断言
  - core 单元测试：`what_isnt_an_address_yet_is_kept_out_of_the_draft_as_text`、
    `an_unfinished_recipient_is_one_entry_that_doesnt_read`（第 5 条的规则）
  - core 集成测试：`an_unfinished_recipient_stays_with_the_message_until_the_draft_changes`（替换了原来
    "打不开"的那条）
  - frontend：`a_field_opens_with_its_addresses_and_then_what_isnt_one_yet`、
    `closing_waits_fixes_or_finishes`、`taking_out_a_recipient_the_draft_doesnt_hold_is_saved`
  - GUI：`an_unfinished_recipient_of_a_server_draft_is_in_its_field`、
    `an_unfinished_recipient_is_in_its_field_when_the_draft_opens_again`；测试里"放一封别的客户端的草稿"的
    准备步骤抽成了 `TestMail::server_draft`。
