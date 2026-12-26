# 草稿与发信

[← 架构](../architecture.md)

## 草稿

`drafts` 一行是正在写的一封信（收件人、抄送、密送、主题、正文）。它同时在服务器的 Drafts
文件夹里有一份副本，见[同步到服务器](#同步到服务器)。

- **正文**是纯文本（`body_text`），可以再有一份带格式的 HTML（`body_html`，写信窗口写的；只是 `<body>` 的内容）。
  有 HTML 时纯文本是它的另一种形式，两者都由编辑器写出、一起存；发出去是 `multipart/alternative`（纯文本在前），
  HTML 里的图片和它 `multipart/related`，其余附件再包一层 `multipart/mixed`。HTML 外面套上文档头，加
  样式，让它看起来和编辑器里一样：`body { white-space: pre-wrap }`（连续空格、缩进照写的显示；编辑器写出的 HTML
  标签之间没有空白）、`p { margin: 0 }`（编辑器里一段就是一行，回车不空出一段距离）、`img { max-width: 100% }`。
  空段落（空行）发出时写成 `<p><br></p>`，否则它没有高度、空行就没了；只在发出的信里这样写，草稿里存编辑器原样的
  HTML（存成 `<br>` 再打开会多一个换行）。不处理 `<style>` 的客户端按默认样式显示：段落之间有间距。
  - **正文是一个整体**：纯文本和 HTML 是同一封信的两种形式，由编辑器一起写出，合在 `DraftBody` 里，只能整个换
    （`DraftChanges::body`），类型上就写不出只换一半的组合。只写纯文本的调用方（agent 的 `update_draft`、CLI 的
    `draft edit`）给 `DraftBody::plain`，格式随之去掉：留着旧的 HTML 会发出两份不一样的内容。MCP 的草稿输出用
    `formatted` 告诉 agent 这一点。
  - **图片是内嵌附件**：`draft_attachments.content_id` 不为空的附件，HTML 用 `cid:` 引用它（`DraftEditor::attach_image`
    添加，Content-ID 随机生成；文件名要是图片的类型）。和别的附件一样计入大小上限。发信时只带 HTML 实际显示的
    图片（`catmail_html::cid_image_ids`），没有 HTML 时一张也不带：用户已经把它从正文里删掉了。
  - **删掉的图片何时删附件**：编辑器保存时不删，因为用户撤销操作还能把图片带回来，删了就会丢失附件；关窗时（`Steps::run` 在最后一次保存之后，即使内容未变也会经过这一步）调用 `DraftEditor::drop_unshown_images`，删掉 HTML 中不再显示的内嵌图片附件。删除失败时只记日志，不阻止关窗，留待下次关窗再删。发送时也不删：发出的邮件只包含 HTML 实际引用的图片，整份草稿会在发送成功后删除；而若发送失败，窗口和撤销历史仍完整保留。若是由非编辑器调用（agent、CLI）提交的纯文本修改并清空了 HTML，则在同一个写事务里直接删掉全部内嵌附件。删除内嵌图片与普通修改一样会递增 `revision`。
- **附件**在添加时复制进 BlobStore（`draft_attachments`），原文件之后改动或删除都不影响。
  一封草稿的附件合计有上限（见下），超出报 `InvalidInput`：复制前按文件大小先拒一次，复制最多读到
  剩余额度多一个字节，超出额度就拒绝（文件读的时候变大也一样），不存下截断的内容：期间草稿腾出了空间
  也不能让一部分冒充整个文件。被拒的内容留给 GC。转发带来的原信附件不受这个限制，但计入之后添加的附件。
  - 已有的草稿经 `attach_file` 添加（GUI、`catmail draft attach`）：写入草稿的事务里再按存下的大小
    查一次合计（期间可能有别的附件加进来）。
  - `create_draft` / `reply` / `forward` 也接受要附上的文件（CLI 的 `--attach`）：按新草稿将用的身份
    算上限（`Drafts::new_size_limits`），草稿就用这个身份建（没指定时先定下当时的默认身份：复制期间
    默认身份可能被改，再解析一次会把附件放到没检查过的身份上），复制完后和草稿在同一个事务里写入，所以草稿一出现就带着附件，
    不会每个附件多一个版本、多一次上传到 Drafts；哪个文件不行就报 `Error::Attach`（带上路径），
    不建草稿。草稿还不存在，没有别人能往里加附件，不必再查一次。
- **附件上限**按服务器说的算（`attachments_limit`）：发这封草稿的 SMTP 服务器（草稿所选身份的）
  在 EHLO 里公布的 `SIZE`（RFC 1870），和账户 IMAP 服务器的 `APPENDLIMIT=<n>`（RFC 7889；Drafts 和
  Sent 的副本要 APPEND 进去），取小的，各自先减去 64 KiB 的头和正文余量、再按 base64（每 57 字节一行
  78 字符）折算。只是估算，正文很长时发送仍可能因 `SIZE` 失败，那一步照常检查。
  - 不知道（还没连过、服务器不公布、`SIZE 0`）时 SMTP 一侧用 25 MiB：Gmail、Outlook 和大多数服务器
    允许的附件大小，编码后约 35.87 MB，正好在 Gmail 的 `SIZE 35882577` 以内（按 Gmail 的值算出来的是
    24.96 MiB）。
  - 无论服务器收多大都不超过 50 MiB：整封信在内存里构建，每次修改后还要整封复制到 Drafts。
  - `APPENDLIMIT=0`（RFC 7889 §5：根本不收 APPEND）由 `Capabilities::append_limit` 照实返回 0，但
    记录时（`connection::Announced::of`）不当作大小：副本多小都存不进去，没有要放得下的东西，
    限制附件也帮不上，发信本身不受影响。
  - 值记在 `identities.smtp_max_size` 和 `accounts.imap_append_limit`（SMTP 服务器是否公布 8BITMIME 一起记在
    `identities.smtp_8bitmime`，见 [Outbox 快照](#outbox-快照)），**每次连接**都与
    服务器现在说的比较，不同就更新（服务器会调整上限，也会不再公布）：发信连 SMTP、同步等连 IMAP 时。
    添加时登录检查（`Verify::Login`）拿到的值由 `add_account` / `add_identity` 在插入的同一事务里写进去，
    第一次发信之前就知道；`Verify::Skip` 添加的要等第一次连接。记录失败只写日志，
    不影响连接。几个身份共用一条 SMTP 登录时（见[重试](#重试)），连接时学到的 SIZE 记到每一个身份上。
- **地址**在保存时检查（`parse_addresses`）：逗号或分号分隔，每一项只能是裸地址或
  "显示名 <地址>"，严格解析，任何一项不合规就报错，不会悄悄少一个收件人；地址必须能原样放进
  `MAIL FROM:<…>` / `RCPT TO:<…>`。非 ASCII 地址需要 SMTPUTF8，暂不支持。
- **NUL** 在保存时从主题、正文、引文和显示名里去掉：它在文本里没有意义，而 IMAP literal 不能带，存进草稿
  会让每次上传失败（以前还会让整个账户的同步失败，因为上传在同步之前）。引用一封带 `=00` 的来信
  就会遇到。
- **回复**（`MailClient::reply`）：发给原信的 Reply-To，没有时发给发件人；回复自己发出的信则发给
  原收件人。回复全部再加上原信的收件人和抄送，去掉自己、去重（地址不分大小写）。主题加 `Re: `
  （已以 `Re:` / `回复：` / `答复：` 开头的不加），原信作为[引文](#引文)，调用方给的文字是正文，发出时在引文上方；
正文没下载时先下载。原信
  的 Message-ID 和 References 复制进草稿（`in_reply_to` / `references_hdr`），原信之后被删也不会
  断开会话；发出后经操作队列给原信加 `\Answered`。`MailClient::can_reply_all` 用同一套收件人规则判断
  回复全部是否比回复多出收件人（抄送不为空），只读头部、不下载正文，界面据此决定是否显示 Reply all。
- **转发**（`MailClient::forward`）：新草稿，收件人和写在转发内容上方的文字由调用方给（`Forwarding`，
  默认都为空；地址在下载之前就检查）；主题加 `Fwd: `（已以 `Fwd:` / `Fw:` /
  `转发：` 开头的不加），正文是调用方给的文字，原信作为[引文](#引文)：`---------- Forwarded message ---------`
  和原信的 From / Date / Subject / To / Cc，再接原信（不加 `> `、不缩进）。原信的附件复制进草稿；
  正文和附件没下载的先下载。全部下载完、内容放进 BlobStore 之后，草稿和它的附件在**同一个事务**里写入，
  任何一个附件取不到就什么也不留（引文的图片取不到只是少一张，见[引文](#引文)）；`put` 紧挨着这个事务，GC 的宽限期覆盖其间。不设 In-Reply-To /
  References：转发开始的是另一段对话。没下载的附件和图片合并成尽量少的 FETCH 取（见
  [正文与附件 / 回复和转发要的部分](bodies.md#回复和转发要的部分)）。
- **作为附件转发**（`Forwarding::as_attachment`，Thunderbird、Outlook 都有）：原信整封作为一个 `message/rfc822`
  附件，文件名是主题加 `.eml`（主题里的 `/` 不当目录，再经 `safe_filename` 处理成能安全保存的名字，没有主题时 `message.eml`），草稿没有
  引文，正文只是调用方给的文字，主题照样加 `Fwd: `。原信完整的头部（Received、DKIM 签名、Message-ID 等）和 MIME
  结构原样带上：转给管理员核查可疑邮件、转交要核对原件的、交给别的工具处理时要的就是这些。原文用
  `body::raw_message` 那条路：已存原文的直接引用它的 blob，没有的整封取一次（同时存下正文）。不读正文，也不复制
  原信的附件和图片。原信计入附件上限：先按 `RFC822.SIZE` 检查，放不下就报错、不下载；下载后再按实际大小查一次。
  发出时的编码见 [Outbox 快照](#outbox-快照)。

## 引文

`DraftContent::quote`（`Quote`）：回复和转发带着的原信，和正文分开存
（`drafts.quote_head` / `quote_text` / `quote_html`），发出时接在正文下面。存的是建草稿那一刻的快照：引文的头
（`QuoteHead`）、原信的纯文本、原信清洗后存下的 HTML（没有 HTML 的信为 `None`）。不存原信的 id：原信之后可能被删、
被 expunge，回复里引的应该是用户回复时看到的样子。

**引文的头是数据，不是文字**：回复是署名（`Attribution`：发件人、时间），转发是原信的头部（`ForwardField` 加值，
From、Date、Subject、To、Cc，有的才有）。措辞只在 `catmail-types` 一处（`Attribution` 的 "On …, … wrote:"、
`ForwardField::label`、分隔行 `FORWARD_SEPARATOR`），排版各处自己做：纯文本是署名一行，或分隔行加一行一个
`名字: 值`（`Quote::as_text`）；发出的 HTML 把转发的头部排成表格，名字加粗一列；写信窗口按名字、值两列排。存的是名字的键，不是 "From" 这些文字：将来按语言换措辞时不用改草稿。值是建草稿时
写好的文字（地址 `Name <a@example.com>`，时间按当时的时区），不是 `Address` 和时间戳：快照本该是用户当时看到的
样子，`catmail-types` 也不必为了显示时间引入时区。`drafts.quote_head` 是整个 `QuoteHead` 的 JSON，类别是它的
标签（`{"reply": …}` / `{"forward": …}`），不另占一列。第三种头 `QuoteHead::Verbatim`（JSON 是 `"verbatim"`）
没有数据：取自其他客户端草稿的引文，署名行和引用标记在引文自己的 HTML 和文字里，各处原样输出（见
[编辑其他客户端写的草稿](#编辑其他客户端写的草稿)）。

**列出草稿不读 HTML**：`list_drafts` 返回 `DraftSummary`（和 `MessageSummary` 一样是列表用的那一份）：正文和引文的
纯文本、有没有格式，不带 `body_html` 和 `quote_html`。GUI 的草稿列表每次 `DraftsChanged`（每次保存、每次上传结果）
都重新读一遍，带上 HTML 就是每份草稿都读出、留下一整封原信；列表和右栏、CLI 和 MCP 的列表只用纯文本。要 HTML 的
（编辑、发送、上传）用 `get_draft` / `edit_draft` 读整份 `Draft`。引文因此分成几列存，不是一列 JSON：列表只取得到
文字，而不必解析整段 JSON。

- **为什么不放进正文**：编辑器（nsh RichEditor，ProseMirror 式的 schema）放不下一封邮件的 HTML，`<style>`、
  表格布局、`font` 和颜色解析时会丢或变形。主流客户端（Gmail、Apple Mail、Thunderbird、Outlook）都把原信
  HTML 整块放进引文，它们的编辑器是 contenteditable；移动端（Gmail、Outlook 的 app）把引文放在编辑器外面，
  发信时接上。catmail 走后一种：编辑器只放用户写的，原信原样发出。也省得每次保存把整封原信序列化一遍。
  放弃的方案：按 schema 能表达的保留（丢格式）；把原信作为编辑器里不可编辑的节点（要自定义节点和序列化）。
- **怎么发出**（`catmail_proto::mime::build`）：
  - **纯文本形式**：依次拼接正文、空行、引文头和原信文本；回复时原信每行加上 `> ` 前缀（`Quote::below`，CLI 和 MCP 查看草稿也用这一输出）。
  - **HTML 形式**：如果正文和原信都没有 HTML，就只发纯文本。否则将正文 HTML（纯文本正文按行转段落）放在 `.catmail-text` 容器中（编辑器样式 `white-space: pre-wrap` 和段落无边距只作用于该容器，不波及原信），随后接上引文头（转发头部排成表格）和原信内容（回复包进收信端识别的 `<blockquote type="cite">`，转发不缩进）。
  - **原信 HTML 样式与布局隔离**：原信有 HTML 时，先用 `catmail_html::nested` 重写其样式表（每个选择器前加 `.catmail-original`，并将 `html`、`body`、`:root` 映射到该元素）再放进文档头，防止原信的 `body { background }` 或 `p { … }` 样式污染整封信。`.catmail-original` 外面再包一层带 `position:relative;overflow:auto;contain:paint` 的外层 `div`，裁掉越界绘制的内容。
    - 之所以套两层，是因为清洗器不禁止定位和变换属性，原信可以用 `position: fixed`、负外边距或 `transform` 把内容移到用户正文或转发头部上方（从而伪造 `From` 或 `Date`）；而原信自己的样式表能选中 `.catmail-original`（它自己的 `body`）并覆盖其样式，却选不中外层包裹的 `div`。
    - 我们没有像 Gmail 那样在清洗阶段直接剥离 `position`：那样只能堵住单一写法，还会破坏读信区的原信排版。
  - **纯文本原信转 HTML**：原信没有 HTML 时按行转为段落，并只在这里把 `>` 开头的行按层数转为嵌套引用（RFC 3676 的引用层级，`catmail_html::quoted_text_html`，写信窗口"在引文里回复"也复用同一函数）；用户自己输入的 `>` 一律视为普通文本。
- **图片**：原信 HTML 里 `cid:` 显示的图片复制成草稿的内嵌附件，换新的 Content-ID（在发出的信里唯一，草稿的
  图片也按它区分），HTML 随之改写（`catmail_html::rename_cid_images`）；没下载的先下载。取不到的、加上就超过
  附件上限的不复制，引文里那张显示为缺失，回复照样建出来：引文是顺带的，不该因为原信的图片让回复失败。
  调用方要附上的文件先复制（`answer_attachments`），图片只用剩下的额度：否则图片先占了额度，单独放得下的文件
  反而让回复失败。额度按复制文件时定下的身份算，草稿也用这个身份建，中途换了默认身份也不会对不上。远程
  图片保留原 URL，加不加载由收信端决定。
- **改动**：`DraftChanges::quote`，`Some(None)` 去掉引文。只改正文（MCP 的 `update_draft`、CLI 的 `draft edit
  --body`）不动引文；编辑器保存的 `DraftChanges::all` 也不动它（写信窗口不把引文交回去），边打字边保存时不必每次把
  整封原信交回去、重写一遍；写信窗口去掉引文、在引文里回复时，那一次保存另给 `quote: Some(None)`（见
  [GUI / 写信窗口](gui.md#写信窗口)）。不是编辑器做的修改当场删掉不再显示的图片（正文和引文的 HTML 都不显示的）；
  编辑器做的要等它关掉（`drop_unshown_images`），撤销还能把正文里去掉的图片带回来。

## 发件身份

`identities`：账户发信用的地址，各有自己的 SMTP 服务器和用户名。账户本身只是 IMAP 邮箱；添加账户时
用 `NewAccount::smtp` 建出它的第一个身份（账户的地址、名字和用户名，`secret_key` 为空：用账户的密码
登录）。之后可以再加，例如经 Resend 这类只提供 SMTP 的服务发信，或给账户的地址换一套 SMTP 登录；这些各有
一个 keyring 条目（见[存储 / 凭据](storage.md#凭据)）。收信、Drafts 和 Sent 仍是账户的 IMAP。

- **默认身份**：每个账户恰好一个（`is_default`，部分唯一索引保证），新草稿从它发；可以换
  （`set_default_identity`，在一个事务里先清掉旧的再设新的），不能删除。列出时默认的在最前，其余按添加
  先后。
- **草稿选身份**：`drafts.identity_id` 必填，读出的 `Draft::identity` 总是一个具体的身份。身份不在
  `DraftContent` 里：只有新建（`create_draft(account, from: Option<IdentityId>, ..)`）可以不指定，存成
  账户当时的默认身份；`update_draft` 的 `DraftChanges::from` 不给就保持原来的身份，而不是换回默认。`reply`、`forward` 也可以指定身份（`from: Option<IdentityId>`），
  和正文、转发的收件人一样在建草稿时就定下，不再事后 `update_draft`；不指定时回复按原信选，转发用默认身份。建草稿时由 repository
  检查身份属于这个账户（复合外键 `(identity_id, account_id)` 兜底）；改身份和改别的内容一样算一次修改。From 头、MAIL FROM 和
  Message-ID 的域名都来自所选身份；Drafts 里的副本也是。
- **修改只换给了的部分**：`update_draft(id, DraftChanges)` 的每个字段（身份、主题、收件人、抄送、密送、正文、引文）
  不给就不动，在存它的那个写事务里读出草稿再换上（`drafts::update`）。编辑器保存的是它显示的全部
  （`DraftChanges::all`）；只改一部分的调用方（MCP 的 `update_draft`、CLI 的 `draft edit`）不必先读出整份再写回，
  它读出之后编辑器存下的其他部分不会被旧值覆盖。
- **编辑器开着时只允许它修改**：`MailClient::edit_draft` 在同一个写事务中将草稿记为"正在编辑"并读出草稿内容，返回 `DraftEditor` 和 `EditMark`（因此外部修改要么发生在此前从而被读出，要么发生在之后从而被拒绝）。具体分工与约束如下：
  - 编辑器的保存、添加和移除附件都经由 `DraftEditor` 发起（只针对它自己持有的那份草稿）；发送也走 `DraftEditor::send`。在 `EditMark` 存在期间，其他入口调用 `update_draft`、`attach_file`、`remove_draft_attachment` 或 `send_draft`（如 MCP agent 的操作）会在写事务检查 `Engine::editing` 时直接返回 `Conflict`，避免发出用户没见过的附件，或出现编辑器下次保存把外部改动覆盖回旧值的情况。
  - 按引用计数记录打开次数：如果同一份草稿同时开了两个编辑器（例如一个窗口正在关闭、另一个刚打开），必须等两个都关掉才解除锁定。
  - `EditMark` 与 `DraftEditor` 分离：`EditMark` 不可复制，由窗口宿主持有（GUI 外壳存放在 `COMPOSERS` 里，窗口移除立即丢弃，不等待视图线程结束）；`DraftEditor` 可复制，交给视图线程使用。
  - **移除附件与删除限制**：移除附件被拒绝时整个写事务回滚并返回错误，无需先额外查询附件归属；删除草稿只有用户能做（MCP 不提供删除工具），且 GUI 运行时 CLI 无法打开同一个数据目录的引擎。放弃的方案是让编辑器实时合并外部修改：要处理输入中的正文框、并发字段冲突、附件列表和发送瞬间的时间差，收益不值，以后真需要协同编辑再做。
- **别人代发要先给用户看**：agent 发信（MCP 的 `send_draft`）分两步：`preview_send` 读出草稿此时要发出去的样子（身份、收件人、正文、附件，以及草稿的 `DraftRevision`），检查与 `send_draft` 相同（不在发件箱里、有收件人、地址可用、没有编辑器开着）；用户确认之后 `send_previewed(id, revision)` 才交给发件箱，只在草稿仍是那个 `revision` 时入队（与编辑器一样在排进发件箱的写事务里检查）。用户确认的就是发出去的：两步之间草稿改了（agent 自己 `update_draft`、用户在别处改）就拒绝，要重新确认。`revision` 不透明，只能来自 `preview_send`。
- **换到另一个账户**：`update_draft` 传入其他账户的身份时，草稿在同一个事务里搬过去（`Drafts::move_to`）：
  - **搬迁与旧副本清理**：更新草稿的 `account_id` 和 `identity_id`，把旧账户 Drafts 里的远端副本转成一条没有关联草稿的上传记录（结算时按 Message-ID 找到后删除，和删除草稿一样），草稿取自其他客户端的邮件时那封邮件也同样留给旧账户删除（见[编辑其他客户端写的草稿](#编辑其他客户端写的草稿)）。对于尚未结算的上传记录，将其 `draft_id` 置空以便结算时删掉它生成的副本（结算逻辑读取的是 `draft_uploads` 此刻最新的 `draft_id`，而不是开始上传时读出的旧值），并清空 `remote_*` 与 `upload_error`，由新账户的同步负责上传到新账户的 Drafts。两个账户都会触发 `DraftsChanged`。
  - **并发上传竞态保护**：旧账户的同步任务可能在列出待上传草稿之后、实际读取草稿之前遇到草稿被搬走，导致读到搬走后的新账户数据。因此 `begin_upload` 只在草稿依然属于目标文件夹所在账户时才记下上传记录，否则直接跳过，避免触发 `(folder_id, account_id)` 复合外键错误让整轮同步失败。附件上限在搬迁时不重新检查，如果超出新服务器的 `SIZE` 限制，由实际发送时报错。
  - **回复不能换账户**：回复针对的原信位于原账户中，发出后要在原账户中为原信加 `\Answered` 标记，而 `reply_to_message_id` 只引用同一账户的邮件（只要 `reply_to_message_id` 或 `in_reply_to` 非空就判定为回复，即使原信已删仍有 `In-Reply-To`）。因此回复切换跨账户身份直接返回 `InvalidInput`；新邮件和转发允许切换账户。
  - **可选身份列表与 CLI 查找**：`MailClient::draft_senders` 返回草稿所有可选的发件身份：回复只列本账户身份，新邮件与转发列所有账户的身份（按账户排列，每个账户的默认身份在前）。CLI 的 `draft edit --from` 在 `draft_senders` 中按地址查找（先查草稿所属账户，再依次查其他账户，见 [CLI](cli.md#添加账户与发件身份)），选到其他账户的身份时同样触发跨账户搬迁。
- **按地址找身份**只有一处：`Identities::by_email`（`MailClient::identity_by_address`），不分大小写；
  几个身份地址相同（经不同服务器）时默认的优先，其次最早添加的。回复和 CLI 的 `--from` 都用它。
- **回复**用原信寄给的那个地址：在原信的 To、Cc 里按顺序找第一个是账户身份的地址；回复自己发出的信
  则用它的发件人。地址对应的身份按上一条找；都不是时用默认身份。账户的地址本身也算
  "自己"（没有身份再用它时也是），不会被加进回复全部的收件人。
- **outbox** 入队时从草稿行复制 `identity_id`（必填，与检查 `revision` 在同一事务）。一轮发送按 SMTP 登录
  分组（见[重试](#重试)），连接失败只推迟经这条登录的条目，退避和账户状态仍按身份（`AccountStatus::send`，
  每项是身份、它的地址和问题，按身份排列）。`FlushReport::errors` 也按身份记下这一轮各台服务器连不上的原因。
- **名字**（From 头里的显示名）只在身份上，账户本身没有：添加账户时填的名字给了它的第一个身份，GUI 加身份时
  预填默认身份的名字。`set_identity_name` 随时可改，空白（或 `None`）表示只用地址；NUL 去掉、首尾空白去掉，
  添加时也一样。From 在上传和发送时才取身份的名字，所以改名在同一事务里把用它写的草稿 `revision` 加一（不动
  `updated_at`，草稿的先后不变），Drafts 里的副本换成新名字；已在 outbox 里的信是入队时冻结的快照，照原样发出。
- **删除身份**：默认身份拒绝（`Conflict`，先把别的设为默认）；outbox 里还有经它发的条目时也拒绝，否则
  那些信就没有服务器了。用它写的草稿在同一事务里改到默认身份（`revision` 加一，重新上传副本），再删行
  （`RETURNING secret_key`）、删它自己的密钥（如果有），并清掉内存里它的发送状态。删除账户时身份随之
  级联删除，密钥见上。
- `add_identity` 带 `Verify::Login` 时先连它的 SMTP 并登录，失败什么都不存（两个前端都这样用）；
  `Verify::Skip` 不连服务器（CLI 的 `--no-verify`）。

## 同步到服务器

`catmail-core/src/drafts/draft_sync.rs`。草稿的 `revision` 与副本的版本（`remote_revision`）不同、又不在
outbox 里时，上传一份新的，再删除旧的：

- **时机**：与操作队列的回放相同（`ops::replay_queued`，持有同步锁）：同步对账完文件夹之后、回放之前；
  `replay_pending`；开启后台同步时，草稿开始被修改时唤醒后台任务（让它算出何时上传），接着的修改只把
  时间往后推，不再每次唤醒。上传在回放之前，被替换的旧副本
  在同一次回放里删除。
- **后台上传等草稿停下来**：GUI 边写边自动保存，每次保存都换一份副本没有意义。后台同步只上传
  `draft_upload_delay`（默认 15 秒，`MailClientBuilder::draft_upload_delay`）内没改过的草稿，被留下的
  草稿到期时后台任务自己醒来（IDLE 的时限取它和下一次完整同步中较早的一个）。最后修改时间只记在内存里
  （`Engine::draft_edited`，按草稿），重启后没有记录的草稿直接上传。记录只在后台同步的一步**开始时**
  清掉已到期的（`forget_settled_drafts`，这一步会上传它们）；在一步进行中才到期的留到这一步之后，
  使下一步立即开始，否则它要等到下一次完整同步。用户要求的上传
  （`replay_pending`、`sync_account`）不等，CLI 的行为不变；`sync_now` 由后台同步来做，同样等
  （见[同步 / 后台同步](sync.md#后台同步与-idle)）。
- **上传**：完整的 MIME（与发信同一个构建函数，但**保留 Bcc 头**，否则重新打开草稿会丢掉密送），
  flags 为 `\Draft \Seen`，每次一个新的 Message-ID。先 APPEND 新的、再删旧的，服务器上始终有一份。
  旧副本与新副本在同一文件夹、同一代际（APPENDUID 刚报告的 UIDVALIDITY）时，按 UID 经操作队列删除
  （见[操作队列](op-queue.md#草稿的远端副本)）。
- **答复丢失**：APPEND 之前用 `write_durable` 记下这次上传（`draft_uploads`：草稿、文件夹、Message-ID、
  版本）。有 APPENDUID 就直接结算；没有答复（断线）的留到下一轮，**先于任何新上传**在文件夹里按
  Message-ID 搜索：找到了就是这次上传的副本，没找到说明没做成。没有 UIDPLUS 的服务器也靠这个搜索拿到
  UID。重试因此不会多出一份。
- **按 Message-ID 删除**：其余要删的副本都转成一条没有草稿的上传（`draft_id` 为空），下一轮按
  Message-ID 找到后删除：删除草稿、发出后（outbox 完成）、被替换的旧副本属于另一代际或另一文件夹时。
  本地记下的 UIDVALIDITY 可能已经过时（文件夹被重建、还没有同步发现），按它删除会变成冲突、副本留下。
  上传期间草稿被删除或发出也一样：`draft_uploads.draft_id` 置空，结算时找到的副本直接删除。
- **结算顺序无关**：比草稿现有副本旧的上传只删除它找到的东西，不会顶替较新的副本。
- **UIDVALIDITY 改变**：副本的 UID 作废，但服务器多半只是重新编号，副本还在。这时副本转成一条待结算的
  上传，按它的 Message-ID 找回并记下新 UID，不重新上传、也不留下重复的一份；找不到再重新上传。Gmail 的 Drafts 换了
  邮箱名时同样处理（见[标签 / 存储](labels.md#存储)）。
- **被拒绝**（如超出配额）：APPEND 被拒绝时什么也没存，原因记在 `drafts.upload_error`，成功后清除。
  每次上传都是整封信，被拒的原因（邮箱满、信太大）一般不会很快消失，所以后台同步不再每轮重传：同一版本
  （`upload_failed_revision`）连续被拒的次数记在 `upload_failures`，下次后台上传在 `upload_retry_at`，
  从 5 分钟起翻倍、最多 6 小时（`Uploads::Settled` 才看它）。草稿一改（`revision` 变了）立即照常上传，
  用户要求的上传（`replay_pending`、`sync_account`）也不等。`upload_retry_at` 是墙上时钟（要跨重启保存），系统
  时间往回调后它会留在"未来"：比现在晚出 6 小时以上的只能是这样留下的，视为已到期（`UploadDue::max_wait`，
  同发件箱的 `bring_forward`，只是在查询里判断、不必改写）。放弃的方案：只记被拒的版本、不改就不再传——
  邮箱腾出空间后，用户不碰草稿就永远上不去。`DraftsChanged` 只在这一轮确实改了草稿（上传成功、被拒、
  结算了一次上传）时发。在发出邮件之前就被拒绝（Dovecot 无法写入时不回 `+`，见 [IMAP](protocol.md#连接层)）
  同样是拒绝，连接照常可用。答复是 OK 但有一行解析不了（`Incomplete`）不算拒绝：邮件已经存下，按 Message-ID
  结算。构建失败（附件的 blob 不见了）同样记录，不挡住其他草稿和操作的回放。
- 账户没有 Drafts 文件夹（或还没同步过、不知道有，或在 Gmail 设置里对 IMAP 隐藏）时草稿只在本地，有了以后由同步上传。
- 只单向上传：Drafts 里其他客户端写的草稿平时是普通邮件，只有用户点 Edit 时才变成本地草稿（见下面的
  [编辑其他客户端写的草稿](#编辑其他客户端写的草稿)）；我们的副本在本地也作为 Drafts 文件夹里的邮件出现（同步拉下来）。
- **认出我们的副本**（`Drafts::copies`）：GUI 的 Drafts 把其他客户端写的草稿和本机草稿列在一起
  （`list_server_drafts`，计数是 `AccountOverview::server_drafts`），要先排除副本。列表和计数用同一个判断：
  - 草稿现有的副本按位置（文件夹、UIDVALIDITY、UID）认，不按 Message-ID：其他客户端改过后以同一个 Message-ID
    存下的那份是另一个版本，应当列出来。
  - Gmail 的草稿邮箱是标签，记下的 UID 不是邮件在"所有邮件"里的 UID，只能按 Message-ID 认。
  - 待结算的上传（`draft_uploads`）还不知道 UID，也按 Message-ID 认。删除或发出的草稿，其副本在下一轮上传之前
    （离线时可能很久）就靠这一条，否则刚删的草稿会作为"别处写的"重新出现。
  - 结算之后副本排队删除，本地的行当场移除；Gmail 上的行在"所有邮件"里，要等同步发现它没了，所以结算时先在本地
    去掉它的草稿标签（`Db::settle_draft_upload`）。
  - 草稿取自的那封邮件（`draft_originals`，见下）按行认，等着删除的也算：它由本地草稿那一行代表，不再另列。

### 编辑其他客户端写的草稿

`MailClient::import_server_draft`（`drafts/adopt.rs`）把 Drafts 里其他客户端写的一封草稿变成本地草稿，随后在写信
窗口里打开。设计见 #565。

- **草稿指向它取自的那一行邮件**（`draft_originals`：邮件、草稿、取用时草稿的 `revision`），不把原邮件记成
  自己上传的副本（`remote_*`）。`remote_message_id` 假定 Message-ID 是我们每次上传新生成的，按它查找、删除才安全；
  原邮件的 Message-ID 是别人的，其他客户端再存一次往往沿用同一个，按它删会删掉对方的新版本（#539 的评审里复现过）。
  按行引用就没有这个问题：
  - 其他客户端重新保存的版本是另一行。原来那行一消失，`draft_originals` 的行随它级联删除，草稿从此是一封普通的
    本地草稿；对方的版本照常列在旁边，谁也不删谁。最坏的结果是多出一封草稿。
  - 不需要 Message-ID，没有这个头的草稿一样能编辑。
  - 导入时不向服务器查任何东西（正文没存下时才下载），离线也能打开已缓存的草稿。
- **没改就不上传**：草稿的 `revision` 还是取用时的那个，原邮件就算它在服务器上的副本（`on_server` 为真，
  `STALE` 不选它）。打开看一眼再关掉，服务器上什么都不变：不会用我们的模型重写一遍（丢掉没建模的头、HTML 变成
  消毒后的）。写信窗口没动过就关闭时照常删除这封刚建的草稿（`Opening::created_here`），等于什么都没发生。
- **第一次改动照常上传，然后删除原邮件**：先上传、后删除的顺序不变。上传结算之后草稿有了自己的副本，原邮件就
  "到期"了（`Drafts::originals_due`），同一轮上传的末尾放手并排队删除（`Db::delete_draft_original`）。上传被拒时
  原邮件原样留在服务器上，本地仍由草稿那一行代表。
  - 标准账户：原邮件就是 Drafts 里的一行，按行永久删除（`Ops::delete_messages`，与列表里删除其他客户端的草稿
    同一条路）。
  - Gmail：行在"所有邮件"里，Drafts 是标签。要删的是它在草稿标签邮箱里的那一份，删除时在那里按 `X-GM-MSGID`
    找到 UID（`uid_search_gm_msgid`），再走旧副本那条按 UID 删除的路，并先在本地去掉草稿标签（见
    [标签 / 存储](labels.md#存储)）。找不到说明它已经不是草稿，只放手。
- **删除和发出**：改过的草稿被删除、或草稿发出（不论改没改过）时，`draft_id` 置空，原邮件在下一轮删除：对用户
  来说它和草稿是同一封。**没改过就删除**只是放手，原邮件重新作为其他客户端的草稿列出，服务器回到打开之前的样子。
  搬到另一个账户（`Drafts::move_to`）同旧副本一样处理，原邮件在原账户的下一轮删除。
- **原邮件离开了 Drafts**（别处移走、Gmail 上去掉了草稿标签）：没有可删的，只放手。
- **同一封邮件只有一封草稿**（`message_id` 是主键）：再次要求编辑返回已有的那封（`ImportedDraft::created` 为假），
  不报冲突；这样的草稿是用户已经在写的，没动过就关闭时不删除。
- **内容**：`catmail_proto::mime::parse_draft` 解析出 From、To、Cc、Bcc、Subject、In-Reply-To、References、
  纯文本/HTML 正文和内嵌图片/附件。From 能匹配身份时沿用该身份，否则用账户默认身份；附件写入 BlobStore（沿用草稿
  附件上限），内嵌图片保留 `Content-ID`。回复只留线程头，不关联本地的原信（`DraftReply::message` 为空）。
- **回复末尾的引文拆出来单独存**（`body_and_quote`）：和本机写的回复一样，引文不进编辑器，否则编辑器的 schema 在
  第一次改动时会把引文里的表格、颜色压平，再用压平的版本替换服务器上的原稿。
  - 拆的位置用读信区折叠引文的同一套判断（`catmail_html::split_trailing_quote`，见
    [GUI / 读信区](gui.md)）：末尾最外层的引用，连同它前面的署名行。拿不准（没有署名行、引用后面还有文字）就
    不拆，全部留在正文里，和以前一样。只对回复（有 `In-Reply-To` 或 `References`）拆；纯文本草稿不拆，编辑器
    本来就保留 `>` 行。
  - 与折叠不同，引文前面什么都没写也拆：折叠怕的是把正文藏起来，这里引文照样显示在写信窗口里，拆错的代价只是
    那段文字要点"在引文里回复"才能改。
  - 拆出来的引文是 `QuoteHead::Verbatim`：署名行和引用标记都是对方客户端写的，属于引文本身，发出时原样接在正文
    下面，不再加我们的署名和 `<blockquote>`。纯文本那一份从 HTML 读出来。
  - 拆完两边显示的内容要和原来一样：样式表两边各留一份（它的规则可能藏起正文里的一段，也可能是给引文排版的；
    引文那份发出时照常限定在引文里）；引文外面套着它原来所在的元素的副本（Gmail 的 `gmail_quote` 外层带着
    class、方向、颜色，样式表的选择器也可能认它）。引文后面还有图片时不拆：折叠可以把它留在原处，拆开它就跑到
    引文上面去了。
- **写了一半的收件人不进草稿，交给调用方。** 草稿是边写边存的，`To: bob`、`To: bob <`、`Cc: dave@` 都很常见。
  草稿只存能发信的地址（`parse_draft` 不丢任何一个：没有地址的那一项留下写着的文字，
  `DraftRecipients::unfinished`；有地址但不能发信的由 `adopt.rs` 按 `check_address` 挑出来）。其余的不存，
  跟着原邮件走：草稿还是导入时的样子（`Drafts::unchanged_original`，`draft_originals` 里记的 revision 没变）
  时，`MailClient::unfinished_recipients(草稿)` 每次都从原邮件的头里读出来（`parse_draft_recipients`），按栏
  返回 `Unfinished`。不是只在导入那一次返回：窗口开着时进程没了，留下的草稿再打开还得有它们，否则一改就把
  原草稿替掉了。
  - 界面把它们接在该栏已有地址后面，当作用户打的字（`Opening::recipients`）。这样的栏解析不了，照写信窗口
    原有的规则：不保存、发送时报错、关闭时要先改好。只看不改就关闭不受这条限制（`Lifecycle::close`）：没有
    任何东西是在这里打的，原草稿原样留在服务器上（这个窗口建的本地草稿删掉，以前建的留着）。
  - **不变量：一个没写完的收件人在输入框里恰好是一项，而且这一项解析不了**（`adopt.rs` 的
    `unfinished_entry`、`unsendable_entry`）。输入框会把里面的文字重新解析成收件人，外来的文字放进去就可能被
    解析成别的客户端从没当过收件人的地址；所以其他客户端写的文字里，分隔项、加引号、加括号的字符（逗号、
    分号、引号、反斜杠、尖括号）一律去掉。于是它拆不成几项，也括不住旁边的项：一项最多变成一个收件人，而且
    只能是用户改了这一项。本身已经是地址的（`"bob@example.com" <>`）写成 `bob@example.com <>`，用户把
    尖括号删掉才算数。有这样一项的栏在用户改好之前解析不了，里面什么都发不出去。
  - 把没写完的那一项删掉也是一次改动：输入框解析得了、内容和草稿存的一样，照样保存一次
    （`Lifecycle` 的 `unfinished`），草稿的 revision 才会变，原草稿才会被替掉；否则下次打开它又回来了。
  - 草稿一改，它就是这里写的东西了，`unfinished_recipients` 不再返回什么：那时它们在窗口的输入框里，由用户
    改成地址或删掉。剩下的缺口是改了别的内容、上传之后窗口还开着时进程没了：新草稿里没有它们，输入框也没了。
    和用户自己打了一半的地址是同一种情况。
- **还没做的**（#565）：
  - 没建模的头（如 `Reply-To`）在第一次改动上传后丢失。
- **备份**：`draft_originals` 引用缓存的邮件，设置备份不带它（见[备份](backup.md#备份什么)）；恢复后这样的草稿
  是普通本地草稿，会上传一份，原邮件重新列为其他客户端的草稿。

## Outbox 快照

`send_draft` 把草稿冻结成 outbox 的一行：

- **构建完整 MIME 原文并存为 blob**：使用 `mail-builder` 按 CRLF、RFC 2047 邮件头和 RFC 2231 附件文件名规则生成正文（除作为附件转发的原信外，其余部分一律编成 7-bit），并在事务外写入 BlobStore；之后每次发送尝试都直接读取同一份字节，不再回读草稿。
  - `Message-ID` 固定生成 `<uuid@发件人域名>`，不泄露本机主机名。
  - `In-Reply-To` 与 `References` 中的 msg-id 会按收信时的同一套合法性规则再校验一次，不合规的直接丢弃；而收发地址与本信自己的 `Message-ID` 不能丢弃，若因包含裸 CR 等非法字符而放不进 `<>`，直接报错拒绝，不依赖调用方提前校验。
- **作为附件转发的原信**（`message/rfc822`）原样放进去：RFC 2046 §5.2.1 只允许它用 7bit / 8bit / binary，原信的
  每个头、DKIM 签名才能一字不差地到收件人那里。全是 ASCII 的用 `7bit`；有 8 位内容的用 `8bit`，只要它去的地方收：
  Drafts 的副本（IMAP 收 8 位内容）总是，SMTP 服务器要上次连接时公布了 8BITMIME（RFC 6152；还没连过的当它公布了，
  几乎所有提交服务器都公布）。服务器没公布、或原信不能原样走 SMTP（NUL、孤立的 CR / LF、超过 998 字节的行），
  就交给 mail-builder 按 base64 编码：这违反 RFC 2046，但 Outlook / Exchange 一直这样发，主流客户端都读得出，
  比发不出去或被服务器改行强。放弃的方案：没有 8BITMIME 时拒发（对用户不友好）；把原信逐层重新编码成 7-bit
  （复杂，还会破坏原信的 DKIM 签名，而保留原样正是作为附件转发的意义）。
  - 编码在构建时定，构建在入队时（"所确认的就是所发的"），所以服务器的能力只能用记下的：在发信连接、添加账户和
    身份的登录检查时记下（`identities.smtp_8bitmime`，与 SIZE 一起，见[草稿](#草稿)）。服务器不再公布 8BITMIME 后
    的第一封仍按 8bit 发出（`begin` 不带 `BODY=8BITMIME`，大多数服务器照收），之后入队的才改成 base64。
- SMTP 信封 `envelope_from` 和 `recipients_json`（所有 RCPT TO，含不在 MIME 头里的密送）单独存。
- 构建在事务外进行，入队时检查草稿的 `revision`（每次修改、增删附件都加一）没变，期间被改过就报
  `Conflict`，不会把旧内容发出去。
- 有 outbox 行的草稿被锁定：不能编辑、删除，不在草稿列表里。发完后随 outbox 行一起删除；取消没发
  出去的发送只删 outbox 行，草稿回到可编辑状态。

## 状态机

`crates/catmail-core/src/send.rs`，转换都是 `Outbox` repository 里的条件 UPDATE。

| 状态 | 含义 | 之后 |
|---|---|---|
| `queued` | 等待发送（`next_attempt_at`） | → `sending`（算一次尝试） |
| `sending` | SMTP 事务进行中，结束标记还没发 | 可重试 → `queued`，永久或第 3 次 → `failed`；发结束标记**之前**先提交 → `unknown` |
| `unknown` | 结束标记已发（或正要发），还没收到答复 | 2xx → `accepted`；4xx / 5xx → `queued` / `failed`；其他答复、断线、超时、进程崩溃都**停在这里** |
| `accepted` | 服务器已接受，待保存到 Sent | 只重试 APPEND，**绝不重发 SMTP** → done；第 3 次失败 → `unsaved` |
| `unsaved` | 已发出，但保存到 Sent 连续失败，原因在 `last_error` | 由用户处理：再存一次（→ `accepted`）或不留副本 |
| `failed` | 被永久拒绝，或暂时失败到第 3 次，原因在 `last_error` | 由用户处理 |
| done | 已发送，需要时已保存到 Sent | 删除这一行和草稿 |

服务器只有收到结束标记 `.` 才可能接受邮件，所以 `unknown` **先写**：那之前出的错都能安全重试；
从写下 `unknown` 起不会自动重发。用户可以重试（可能收到两封）、确认已送达（`mark_outbox_sent`，
之后只保存到 Sent）或取消。

- 用户的这些决定先拿该账户的发送锁：发送中的条目在等答复时就是 `unknown`，此时改动它，随后到来的
  250 就记不下来了。所以等这次尝试结束，决定作用于它留下的状态。例外：取消一封还在排队（`queued`）
  或已失败（`failed`）的不等锁，立即删除（`Db::withdraw_outbox`，带状态条件的 DELETE）。一轮发送从头到尾
  持有发送锁，等它结束时这一轮早把排在后面的那封发出去了；而尝试只从 `queued` 开始、且开始本身是
  带条件的 UPDATE（`begin_send`），两者不会交错。
- 残留的 `sending` 说明尝试死在结束标记之前，退回 `queued`：打开引擎时（拿到数据目录锁后）全部
  处理一次；拿到某账户的发送锁时也处理该账户的（写库失败、flush 被取消等），不必等到重启。
- **落盘。** SQLite 平时是 WAL + `synchronous=NORMAL`：进程崩溃不丢提交，断电却可能丢掉最近几次，
  `unknown` 会退回 `sending`、重启后被重发。所以 `unknown` 和保存到 Sent 的尝试计数用
  `Store::write_durable` 提交（只对这次提交 `FULL`，之前的提交一并落盘）。不全局开 `FULL`：同步时
  每批邮件都要提交，每批都等 fsync 会拖慢同步，排在后面的本地操作也要跟着等。

## SMTP 客户端

`catmail-proto/src/smtp/`，自己实现而不用 lettre：状态机要区分"结束标记发出之前 / 之后"的失败，
lettre 的 `send` 不暴露这一点；自己实现还能共用 `TlsConfig`、超时和 STARTTLS 的处理。一次事务拆成
`begin`（MAIL FROM、逐个 RCPT TO、DATA）、`write_message`（点填充后的正文，不含结束标记）、
`end_message`（结束标记并等答复，RFC 5321 允许服务器想 10 分钟），调用方在后两步之间提交 `unknown`。

- 任何一个收件人被拒绝就 RSET 整个事务，错误里带上那个地址：不会一部分人收到、一部分人没收到。
- **防止换行符注入结束标记（点填充与 SMTP smuggling）**：SMTP 协议以单独一行的 `.` 作为邮件正文结束标记。若正文某行本来就以 `.` 开头，发送端必须在该行首额外补一个 `.`（称为**点填充**，dot-stuffing），接收端会自动剥去这层前缀；但如果正文中混入未配对的孤立 CR 或 LF，部分服务器在识别行边界时可能产生分歧，从而在正文中间提前认出结束标记，即 **SMTP smuggling** 漏洞。因此发送前先把正文里所有孤立的 CR 或 LF 统一规范化为 CRLF，再做点填充，保证没有任何服务器能在正文内部误判出结束标记。
- EHLO 用 `[127.0.0.1]`：地址字面量合法，又不暴露主机名和内网地址。
- 服务器声明 SIZE 时，超出的邮件直接失败；有 SIZE 时在 MAIL FROM 带上大小。连上时记下 SIZE，用来限制
  草稿的附件（见[草稿](#草稿)），也记下是否声明 8BITMIME（见 [Outbox 快照](#outbox-快照)）。邮件不全是 ASCII
  且服务器声明了 8BITMIME 时在 MAIL FROM 带 `BODY=8BITMIME`。
- 服务器不提供 AUTH 时不登录（本地中继）；STARTTLS 配置了就必须成功。
- EHLO 回 4xx 是暂时失败；5xx 才算不支持 ESMTP。
- 结束标记之后：2xx 都算接受；4xx / 5xx 是拒绝，服务器已丢弃邮件；其他答复按结果未知处理。

## 重试

- **按登录分组。** 一轮把排队的信按发件身份的 SMTP 登录分组（`connection::smtp_logins`）：服务器、用户名
  和密码都相同的身份（例如同一个邮箱服务商里设置的几个别名）共用一条连接，keyring 条目每个只读一次。密码
  不同就分开：其中一个过时了，用它登录失败不该挡住另一个。共用的连接登录失败时，每个身份都记上这次失败，
  这一组推迟的间隔按组里失败次数最多的身份算。
- **各组并发。** 每组在这一轮的任务里各自一个 future（`join_all`），先连接、再按入队顺序逐封发送，发完
  各自 QUIT。一台服务器不回答时（每次读写最多等 60 秒）只拖住经它的信。各组的 `unknown` 照旧在结束标记
  之前用 `write_durable` 提交；存 Sent 之前的重试、`FlushReport` 的合并都等各组结束（条目按 id 排序）。
  一组中途出错时其他组照样做完，再返回第一个错误。不用 `spawn`：账户被删除时整轮随 future 一起被丢弃，
  发送锁释放后不会还有一组在发。
- 每组先连上并登录 SMTP 服务器，再开始第一封（`begin_send`），同一组的多封邮件复用这条连接。连接时
  的失败（连不上、TLS、登录被拒绝、读不到密码、服务器缺少所需能力）属于发件人（账户或身份）而不是某一封信：这一轮
  所有排队的都推迟到同一时刻，不计尝试次数，`last_error` 写上原因；间隔按**发件人**连续失败的次数从
  30 秒起翻倍、最多 30 分钟（失败次数记在账户状态里，见下）；睡眠醒来后先从 2 秒起快速重试（见
  [后台 / 系统睡眠与唤醒](background.md#系统睡眠与唤醒)）。否则密码错误时每轮会让一封变成 `failed`，
  打开后台发送后整个发件箱就在无人值守时逐封失败了。
- 开始之后的 4xx、断线、超时是这封信的暂时失败，按它自己的尝试次数同样退避；5xx、服务器缺少所需能力
  （如 SIZE 超限）、邮件过大是永久失败。
- **尽早告诉用户。** 一封信尝试到第 3 次（`MAX_ATTEMPTS`，退避 30 秒、1 分钟，大约一分半钟）仍是暂时失败，
  也转为 `failed`，不再无限重试：连续三次都失败的，多半不是马上就会好（邮箱满、账户受限），信留在发件箱里，
  用户随时可以重试（尝试次数从零算）或改回草稿。连接失败不计次数，所以离线期间不会因此失败。放弃的方案：
  像 MTA 那样重试几天——客户端的用户在等结果，排着不动比明确失败更难察觉。
- **账户状态。** 连接成功或失败都记进引擎的每账户状态（`MailClient::account_status` 的 `send`），变化
  时发 `AccountStatusChanged`，前端据此提示"密码被拒绝"等，不必从某一封信的 `last_error` 去猜。
  发信问题自带所属身份的地址，几台服务器都出问题时前端全部列出，不必再去身份列表里查。
- **flush 的结果。** `flush_outbox` 返回 `FlushReport`：处理过的条目（推迟的也算）按最终状态列出，
  连接失败时 `errors` 按身份记下各自的原因（带 `transient`）：一个身份的密码被拒绝、另一个的服务器
  暂时连不上时，两者都在，不会互相覆盖。调用方据此区分"稍后重试即可"和"要先改账户"，
  不必再读账户状态，那可能是别的发送留下的。连接失败不作为 `Err` 返回：那样调用方就丢了被推迟条目的
  结果；`Err` 只用于一轮中途出错。
- 一轮中途出错（例如写库失败）时，已经做完的也照样发 `OutboxChanged`。
- **系统时间往回调。** `next_attempt_at` 是墙上时钟，要跨重启保存，不能像同步那样改用内存里的单调时钟。
  往回调之后，之前推迟的条目的到期时间留在"未来"，本该很快重试的要等到时钟追上来。任何退避都不超过
  `MAX_BACKOFF`，晚于 `now + MAX_BACKOFF` 的时间只能是这样留下的：后台发件每一轮先把它们改成现在
  （`Outbox::bring_forward`），再找到期的条目，下一轮的等待也就按改过的时间算。

## 保存到 Sent

被接受后在同一轮里立即 APPEND（带 `\Seen`），失败的留到之后几轮重试，第 3 次仍失败就转为 `unsaved`、
不再自动重试（同上，尽早告诉用户）。不能用 `failed`：信已经发出去了。用户可以再存一次（`retry_outbox`，
尝试次数保留，于是先查 Sent）或放弃副本（`cancel_outbox`，和 `accepted` 一样删掉条目和草稿）。目标优先用本地已知的 Sent
角色文件夹；账户还没同步过时用 LIST 按同步相同的角色规则现找；没有 Sent 就跳过。APPEND 走按需
下载的连接池。

APPEND 的答复也可能丢失，所以尝试次数在每次尝试**之前**加一：第一次直接 APPEND，第二次起（包括同一
次尝试里换新连接重来）先 EXAMINE Sent、按 Message-ID `UID SEARCH HEADER`，已经在了就不再 APPEND。

有的服务器自己把经它的 SMTP 发出的邮件存进已发送（Gmail 会），再 APPEND 会多一份。所以身份记下"服务器会
自动存已发送"（`identities.saves_sent`，`Identity::server_saves_sent`），是的跳过这一步：

- **用户说了算**：GUI 的身份设置和 CLI 的 `identity saves-sent <id> yes|no|auto` 可以改它
  （`set_identity_saves_sent`），改过之后不再猜；`auto` 放回去重新猜。
- **没说过时猜**：服务器是 Gmail 的（`X-GM-EXT-1`），或账户登录的服务商已知会存（`accounts.server_saves_sent`，
  添加 OAuth 账户时按服务商记下：Exchange Online、Gmail，见 [OAuth 登录](oauth.md#保存到已发送)），而身份经
  同一个登录、同一个域（`imap.gmail.com` / `smtp.gmail.com`，`outlook.office365.com` / `smtp.office365.com`）的
  SMTP 发信。身份经别的服务器发出的它们看不到，照常保存；
  别的服务商一概当作不存。
  看的是服务器是不是 Gmail，不是账户模式："所有邮件"在 IMAP 中隐藏的 Gmail 账户也自动存已发送。
- **猜测不存下来**，每次保存时现猜：存一个默认值就得在添加身份、第一次认出 Gmail 时各写一次，还要另记
  "用户改过"，而结果和现猜一样。猜的依据是记下的 `accounts.gmail_server`，每次连上 IMAP 服务器时记下
  （`connection::connect`；带登录检查添加账户时由那次登录记下），界面显示和保存用的是同一个值。不检查登录
  添加、还没连上过的账户记下的是 false：保存要连上服务器，拿到会话之后按它（也就是连接时记下的）再猜一次，
  第一次同步之前从 Gmail 发出的也不会多存一份。

见[位置与标签](labels.md#草稿与已发送)。

## 谁来发

`MailClientBuilder::send_in_background(true)` 时引擎起一个后台任务，按 `next_attempt_at` 和入队、
重试的通知处理到期的条目（GUI 用）；它只持有 `Weak<Engine>`，不会让数据目录锁一直被占着，并且
随引擎的关闭信号结束，借用的 runtime 上也不会在客户端没了之后再睡上最长 30 分钟。CLI 不开
后台发送，免得一个无关的命令在背后发信：`catmail send` 入队后立即 `flush_outbox`，失败的留给
`catmail outbox flush`。每账户一把发送锁（`Engine::send_permit`），后台发送和手动 flush 不会同时
处理同一条。

发送相关的事件：`DraftsChanged`、`OutboxChanged`；服务器接受一封邮件时另有 `MessageSent`。
