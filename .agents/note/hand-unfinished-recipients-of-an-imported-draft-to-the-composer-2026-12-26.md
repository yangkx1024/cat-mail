# Hand unfinished recipients of an imported draft to the composer

- Date: 2026-12-26
- Type: feature

## Background

#565 第 3 点。编辑其他客户端写的草稿时，只要有一个收件人没写完（`To: bob`、`To: bob <`、`Cc: dave@`），
整个导入就被拒绝。草稿是边写边存的，写了一半的草稿恰恰最可能被接着写。

## Decisions

- **草稿仍然只存能发信的地址**，没写完的交给界面，放进收件人输入框，接在已有地址后面，当作用户打的字。
  - 不选"存进草稿"：`drafts` 的收件人列是地址，发信、MCP、CLI 都假定它们能用；为导入加一种"未完成的收件人"
    要改表和所有读它的地方。
  - 不选"丢掉没写完的"：悄悄少一个收件人正是原来宁可拒绝导入也要避免的。
- **它们跟着没改过的原邮件走，不是导入时返回一次。** `MailClient::unfinished_recipients(草稿)`：草稿还是导入
  时的样子（`draft_originals` 里记的 revision 没变）就从原邮件的头里读，否则是空的。
  - 第一版是 `ImportedDraft::unfinished`，只有建草稿的那次调用拿得到。审查指出的漏洞：窗口没动过、进程没了，
    本地草稿留下来却不带它们；再打开只有地址，一改就把原草稿替掉，没写完的收件人悄悄没了。
  - 现在不管草稿怎么打开（列表里的 Edit、读信区的 Edit）结果都一样，也不再需要"同时问两次，先到的那个拿到"
    这种分支。代价是每次打开这样的草稿多读一次原邮件（导入时已经存下，只解析头）。
- **两种"没写完"分两层挑。** 没有地址的那一项（mail-parser 只给出名字）在 `catmail-proto` 留下文字；有地址
  但不能发信的（`dave@`）由引擎按保存草稿时同一个 `check_address` 挑出来，写成 `名字 <地址>`。
- **什么都没改就关闭，不要求先改好收件人**（`Lifecycle::close` 看 `edited`）。写信窗口原来的规则是有解析
  不了的栏就不让关，因为关了会丢掉打的字；导入的草稿一打开这一栏就解析不了，而用户什么都没打。改过任何东西
  之后原规则照常生效。
- **不变量：一个没写完的收件人在输入框里恰好是一项，而且这一项解析不了**（审查了三轮之后才立下的）。
  - 问题的根子：把别的客户端留下的结构化数据（只有名字、没有地址的收件人）压成自由文字，放进一个会重新解析
    成收件人的输入框。外来文字的任何一部分都可能在用户改了别处之后变成收件人，而哪个客户端都没把它当过
    收件人。前三轮各堵了一种解析方式（整段是地址；引号把两项括成一项；名字里的逗号把一项拆成两项，补全后
    一项时前一项跟着生效），都是修实例。
  - 现在其他客户端写的文字里，分隔项、加引号、加括号的字符（逗号、分号、引号、反斜杠、尖括号）一律去掉。
    于是一项拆不成几项，也括不住旁边的项，最多变成一个收件人，而且只能是用户改了这一项。本身已经是地址的
    写成 `bob@example.com <>`，用户删掉尖括号才算数。
  - 测试断言的是这条性质本身（每一项 `split_addresses` 恰好一项、解析不了；夹在两个地址中间时项数不变），
    不是逐个攻击方式。
  - 考虑过、没选的另一条路：外来文字根本不进输入框，在收件人栏下面单独列出来让用户重打。构造上不可能被
    重新解析，但要加界面和"已处理"的状态，还丢了接着打的便利，而 `To: bob` 这种最常见的情况接着打最顺手。
  - 中间试过"解析得了就直接算作草稿的地址"，被否了：那样不用用户确认就能发出去，风险没变。
- **删掉没写完的那一项要保存一次**（审查后加的）。删掉之后输入框的内容和草稿存的一样，原先判断"没变化"就不
  保存，revision 不变，下次打开它又从原邮件里读出来，服务器上的草稿也没改。`Lifecycle` 记着"打开时带着草稿
  没有的收件人、之后还没保存过"，这时输入框解析得了就保存。
- **剩下的缺口**，接受：改了别的内容、上传之后窗口还开着时进程没了，新草稿里没有它们，输入框也没了。和用户
  自己在输入框里打了一半的地址是同一种情况。

## Implementation

- `catmail-proto`：`draft_addresses` 返回 `DraftRecipients { addresses, unfinished }`，`parse_draft` 不再因
  收件人失败；`parse_draft_recipients` 只解析头（`mime/mod.rs`、`mime/content.rs`）。
- `catmail-store`：`Drafts::unchanged_original`。
- `catmail-core`：`adopt.rs` 的 `split` / `recipients` 把三栏分成地址和文字；`unfinished_recipients`、
  `Unfinished`（导出）、`MailClient::unfinished_recipients`。
- `catmail-frontend`：`ComposeFrom::start` 拿到编辑标记后问一次；`Opening::recipients` 是三栏打开时的文字
  （`recipients_text`）；有没写完的就把焦点放在收件人栏；`Lifecycle::close`。
- `catmail-gui`：`composer/view.rs` 用 `Opening::recipients` 填三栏、决定是否展开抄送密送。
- 测试：proto `a_recipient_that_isnt_written_out_yet_is_kept_as_text`；store 在
  `a_draft_taken_from_a_message_isnt_uploaded_until_it_changes` 里；core 单元
  `what_isnt_an_address_yet_is_kept_out_of_the_draft_as_text`、集成
  `an_unfinished_recipient_stays_with_the_message_until_the_draft_changes`（替换原来断言拒绝的那条）；frontend
  `a_field_opens_with_its_addresses_and_then_what_isnt_one_yet`、`closing_waits_fixes_or_finishes`；GUI
  `an_unfinished_recipient_of_a_server_draft_is_in_its_field`、
  `an_unfinished_recipient_is_in_its_field_when_the_draft_opens_again`，搭建抽成 `TestMail::server_draft`。
