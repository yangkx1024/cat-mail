# IMAP / SMTP 连接

[← 架构](../architecture.md)

SMTP 客户端见[草稿与发信](sending.md#smtp-客户端)。

## IMAP 库

IMAP 这一层都是 `catmail-proto` 自己写的，底层可以是任意 `AsyncRead + AsyncWrite`，便于 STARTTLS 升级和测试：

- 命令编码：`imap/command.rs`。
- 分帧：`imap/framing.rs`。
- 连接的驱动（tag、literal 与续行、AUTHENTICATE、STARTTLS、IDLE / DONE）：`imap/connection.rs`。
- 响应解析：`imap/parse/`。

### 响应解析器

解析器拿到的是分帧之后的一条完整响应（一行加上它声明的 literal），读成 `Line`。它只读这个客户端用得到的东西：

- **用不到的那一类响应不算错。** 例如服务器发来 `* NAMESPACE …` 或某个扩展的响应，读成 `Line::Other`，里面的内容不解析，连接层直接略过。例外是 `* ESEARCH`（RFC 4731）：它是搜索结果的另一种写法，我们从不请求，也不读；略过它会让搜索看起来什么都没找到，同步会把本地的邮件当成已删除，所以它算读不出来。
- **FETCH 里用不到的项直接跳过**，嵌套多深都可以（`ENVELOPE`、`EMAILID`）。
- **用得到的项格式坏了，只丢这一项。** 例如 `FLAGS NIL` 或只有类型的 `BODYSTRUCTURE ("TEXT")`：这一项不出现在结果里，同一条响应的其他项照常读出来。调用方知道自己请求了什么，缺了就是 `Incomplete`，见下面的“请求过的 FETCH 项必须都在”。
- **用得到的那一类响应整体格式不对，才算读不出来**（例如括号不配对的 `* 3 FETCH (((`），由连接层计数。
- **BODYSTRUCTURE 直接读成 `MimeNode`**，字符串保持服务器发来的字节。附带的邮件（`message/rfc822`）里面的结构不展开。嵌套超过 32 层的结构当作坏掉的一项。
- **正文不另占一块内存。** `BODY[…]` 的 literal 和整条响应共用一块缓冲区（`Bytes`）。取整封邮件时响应用完就释放，缓冲区交给返回的 `Vec<u8>`，一封 30 MB 的邮件在内存里只有一份。一次取几个部分时各自复制出来：它们共用一块缓冲区，不复制的话一个小部分会占住整块。
- **响应码**只有用得到的几个有自己的变体（`CAPABILITY`、`UIDVALIDITY`、`UIDNEXT`、`HIGHESTMODSEQ`、`APPENDUID`、`COPYUID`、`BADCHARSET`、`MESSAGELIMIT`），其余按大写的名字记下（`Code::Other("NOMODSEQ")`）。解析器同时留着带响应码的原文和响应码之后的部分，显示哪一个由连接层决定：错误信息用原文，因为 `[ALERT]`、`[OVERQUOTA]`、`[AUTHENTICATIONFAILED]` 往往最能说明出了什么事；问候语用响应码之后的部分，免得带上一长串 `[CAPABILITY …]`。
- **已知的服务器偏差写在语法里**，注释里写了是哪个服务器：不带 `IMAP4rev1` 的 CAPABILITY、163 的空 STATUS、iCloud 的 `NIL` 传输编码、Gmail 没有子部分的 multipart、`INTERNALDATE NIL`、括号前多出的空格。

解析的是不可信的输入：不用 `unsafe`，不按下标取字节，跳过嵌套的列表靠计数而不是递归。`imap/parse/tests.rs` 把语料里每条响应在每个位置截断、把每个字节换成一组特殊字节，解析器不能 panic。

### 为什么自己写

之前用的是 [`imap-proto`](https://github.com/djc/imap-proto)（#598 换掉）：

- 它的 0.18.0 没有发版的时间表，我们一直用 `[patch.crates-io]` 固定在 main 的一个 commit 上。
- 那个 commit 遇到 `INTERNALDATE NIL` 会 panic，而每次拉邮件摘要都请求 `INTERNALDATE`。
- 它把 BODYSTRUCTURE 里的字符串按 UTF-8 有损转换，不是 UTF-8 的附件文件名读出来是 `U+FFFD`，在我们这边补不回来。
- 我们只用它的一小部分，却要在它外面打补丁：不带 `IMAP4rev1` 的 CAPABILITY 它读不了，不认识的响应码要从文字里再抠出来。

IMAP 响应的完整语法很大，但我们用得到的只是其中一小块，解析器本体约一千行。

imap-proto 已经整个去掉（依赖、`[patch.crates-io]`、`deny.toml` 的 `allow-git`）。换的过程中，测试里曾把每条响应同时交给两个解析器对照，假服务器和 Dovecot 的测试都这样跑过；对照随 imap-proto 一起删了。留下的是 `imap/parse/corpus.rs`：一份响应的语料，大部分来自 imap-proto 自己的测试，记录了真实服务器发过什么，解析器的测试逐条读它。

更早用的是 imap-next / imap-codec，不用它们的原因：

- **imap-codec 难以扩展。** imap-types 的命令和响应都是封闭的 enum：`Store` 只能带 flags，FETCH 少一个
  数据项就发不出命令，回答里多一个不认识的项就丢掉整行。每个它不支持的扩展（Gmail 的 `X-GM-*`，以后的
  OBJECTID、PREVIEW 等）都只能等上游，而上游一直是 alpha，每次升级都可能不兼容。
- **imap-next 的状态机要一再绕过：** APPEND 收到 NO 后仍等着发 literal、只限单条响应的大小、事件里带着
  只在 release 构建脱敏的凭据，以及 imap-codec 漏开的 `nom/alloc`。它负责的连接部分我们大多已经自己写了。
- 不用 async-imap：它是持有连接的会话层，又会回到在别人的状态机外面打补丁。

BODYSTRUCTURE 里的字符串保留原始字节，所以不是 UTF-8 的附件文件名直接从结构里读，不再另取各部分的 `BODY.PEEK[<section>.MIME]`（见[正文与附件](bodies.md#原始字节的邮件头)）。

`BODY[…]` 方括号里的内容，请求和答复用同一个类型。例如取第一个部分里的第二个部分：请求时由 `Section` 写出 `BODY.PEEK[1.2]`，答复里的 `BODY[1.2]` 由解析器读回一个相等的 `Section`，两边直接比较。部分的编号（`1.2`）是 `catmail-types` 的 `PartPath`：从 BODYSTRUCTURE 算出来，存进附件行的 `part_section` 列，下载附件时再交回 `Session::fetch_sections`，中间不经过没检查过的字符串。它只接受从 1 起、不带符号和前导零的数字，所以一个部分只有一种写法。读答复的地方只取自己请求的那种 section：整封原文只认 `BODY[]`，各部分只认不带后缀的编号，邮件头只认 `BODY[HEADER…]`。

## 连接层

- **分帧。** 读到的字节按行和 literal 切成完整的响应（行尾 `{n}` / `{n+}` 声明 literal，长度逐字节跟踪，
  可以带任意多个前导零），literal（邮件内容）原样通过。一条响应超过 100 MiB（声明了还没读到的 literal
  也算）就放弃这条连接。只有 LF 的行尾补上 CR：有的服务器偶尔这样发，而解析器只认 CRLF。
- **默认严格。** 无法解析的响应由连接层计数，`Connection::execute` 只要丢弃过一条就返回
  `Incomplete`：LIST、SEARCH、EXAMINE、flags 这类结果缺一行就会被误当成删除或"没变化"。新命令
  默认就是安全的；只有明确能处理缺行的调用（拉邮件头和预览、NOOP、ID，以及 STORE / COPY / MOVE / EXPUNGE 这些改动）用 `execute_lossy`，见
  [同步 / 容错](sync.md#容错)。
- **请求过的 FETCH 项必须都在。** 解析器遇到格式损坏的已知项（如 `FLAGS NIL` 或只有类型的 `BODYSTRUCTURE`）只丢掉这一项，整行依然读得出来。因此 `Session` 会检查每封有答复的邮件是否包含本次请求的所有数据项（flags、大小、整封原文、`BODYSTRUCTURE` 及各 section）：如果服务器对某个 section 明确回 `NIL`，算作已返回该项；但如果彻底漏掉某一项，就返回 `Incomplete`。拉邮件头时若某封缺了 `BODYSTRUCTURE`，会立即去掉 `BODYSTRUCTURE` 再重取一次。服务器主动多返回、但不认识的扩展项照常忽略。
- **只有 IMAP4rev2 的服务器。** `* CAPABILITY …` 和响应码 `[CAPABILITY …]` 按空格读出能力列表，不要求
  里面有 IMAP4rev1：有的服务器只声明 IMAP4rev2（RFC 9051）。
- **宽松地读已知的服务器错误。** QQ 邮箱的 `INTERNALDATE "2-Oct-2026 …"` 缺少一位日期前的空格（RFC 3501
  要求 `" 2"` 或 `"02"`）。解析器不校验 INTERNALDATE 的写法，日期由会话层解析（`internal_date`），
  三种写法都接受，否则每月 1–9 号的邮件全部拉不到。
- **命令的参数**按字节选最简单的形式：atom（不含 `]`，有的服务器不认），否则带引号的字符串（7 位、没有
  CR / LF），否则 literal；literal 里不能有 NUL（返回 `Error::InvalidInput`，什么也没发出）。服务器有
  `LITERAL+` 时 literal 一律不等 `+`（`{n+}`），有 `LITERAL-`（如 Gmail）时 4096 字节以内不等，否则都等。
- **APPEND 被提前拒绝。** 带 literal 的命令发出第一行后，服务器可以不回 `+` 而直接回 tagged NO
  （Dovecot 无法写入时就这样）。这条命令就此结束，剩下的不再发送，是普通的拒绝（`Error::Command`），
  连接照常可用。
- **一条命令的回答总量有上限。** 单条响应有上限，条数没有，而一条命令的全部 untagged 响应要攒到 tagged
  完成才返回。所以连接层按字节计数，每条响应另加 128 字节（解析后的响应本身就有 112 字节，`* 1 EXISTS`
  只有 12 字节，只数字节的话一堆小响应能占到上限的好几倍），一条命令超过 256 MiB 就返回 `Error::Protocol`，
  连接不再可用（见下一条）。我们要的最大回答是一整封邮件，正常服务器碰不到。IDLE 不攒响应，不计数。
- **半途放弃的命令让连接不可用。** 连接从发出一条命令起标成"不同步"（`out_of_step`），读到它的 tagged
  完成才清掉。所以读答复出错、超时，或者这条命令的 future 被 `select!` / 超时丢掉之后，下一条命令直接
  返回 `Error::Protocol`，不会把上一条剩下的答复当成自己的。调用方本来就会丢掉这样的会话，这一条是兜底：
  靠调用方的推理（`prefetch.rs`、后台同步的 `step`）不再是唯一的保证。
- **命令不进错误和日志**，只放命令名（`Command::name`）：LOGIN 带着密码。命令的字节在发出后清零。
- 每次网络读写超时 60 秒。
- TCP keepalive：安静 60 秒后开始探测，间隔 15 秒（`net::configure`，经 socket2；tokio 不暴露）。NAT
  无声地忘掉连接时几分钟内就能发现，而不是等到下一条命令或 IDLE 到期。
- 命令装不下的输入（APPEND 的邮件里有 NUL，IMAP literal 不能带）返回 `Error::InvalidInput`：什么也没
  发出，连接照常可用，不是致命错误。
- **每条命令的邮件数上限**（MESSAGELIMIT，RFC 9738）。服务器可以只处理一条命令里的 N 封：SEARCH、
  FETCH、STORE、MOVE（都是 UID 形式）和 UID EXPUNGE 从最大的 UID 往下做 N 封就停，照样回 OK，带
  `[MESSAGELIMIT N LastUID]`（在 tagged OK 里，也可能在 untagged NO 里），`LastUID` 是做到的最小 UID；
  COPY 超过 N 封就整条拒绝（`NO [MESSAGELIMIT N]`，一封也不复制）。把截断的结果当成完整的，同步会把
  更早的邮件当成服务器上已经删了，标志的变化会漏掉，批量改动只做了一部分。所以 `Session` 自己续完，
  调用方看到的总是完整的结果：
  - SEARCH 在原来的条件后面加上 `UID 1:<LastUID-1>` 再发，FETCH 把 UID 集合截到 `LastUID` 以下再发，
    结果合并，直到不再带这个码（`execute_below`）。和缺行一样，`Connection::execute` 把带这个码的回答
    当成不完整（`Truncated`）：新命令默认安全，只有续发的地方自己处理这个码。
  - STORE、MOVE、UID EXPUNGE、COPY 按 UID 分段（`change_uids`）：服务器声明了 `MESSAGELIMIT=N`（COPY
    还看 `SAVELIMIT=N`）时一开始就按 N 封一段、从最大的 UID 往下发；被 `NO [MESSAGELIMIT N]` 拒绝时
    （什么都没做）按 N 封重分；带着码的 OK 只做了一部分，就对 `LastUID` 以下的再发。集合里服务器没有的
    UID 也算一封，一段不会超过 N 封。
  - 没给 `LastUID`、或者 `LastUID` 没有比上一次更低（服务器出错，续下去会死循环）时，剩下的没法要，
    返回 `Error::Truncated`（不是致命错误）：结果不完整，不能当成完整的用，改动可能只做了一部分。
    数读不出来的码（如 `[MESSAGELIMIT 0 0]`：两个数都必须非零，读成 `Code::MessageLimit(None)`）也一样：服务器还是说了停在半路，只是不知道停在哪。tagged NO 里的这种
    码就是普通的拒绝（`Error::Command`）。
  - COPY 本来"被拒绝就什么都没复制"，分段以后前面的段可能已经复制了：后面一段被拒（如 `OVERQUOTA`）时
    返回 `Truncated` 而不是 `Error::Command`。没有 MOVE 时的移动（COPY 再删除）把它当成答复丢失：op
    留着，下次重放先从 checkpoint 找出已经复制的那些（见[操作队列 / 没有 MOVE 的服务器](op-queue.md#没有-move-的服务器)），不会复制第二遍。
  - APPEND 一次只追加一封，不受上限影响；EXPUNGE、CLOSE 和 `STATUS` 按 RFC 不受限制。IDLE 之后按序号
    问 UID 的 FETCH 被截断时，当作不知道哪些邮件的标志变了（`ChangedFlags::Unknown`）。
  - 接过的服务器（Gmail、QQ、163、iCloud、Dovecot）都没见过这个码；testkit 的假服务器用
    `Faults::message_limit` 模拟（可以不声明能力，或不给 `LastUID`）。
- **Gmail 的扩展**（`X-GM-EXT-1`）：FETCH 的 `Items::Gmail`、`uid_store_labels`、`uid_search_gm_msgid`，
  见[位置与标签 / 协议](labels.md#协议)。

## IDLE

`Session::idle(stop, max)`（RFC 2177）在选中的文件夹上 IDLE，直到服务器报告变化（EXISTS、EXPUNGE、
VANISHED、FETCH）、`stop` 完成或过了 `max`，然后发 DONE、等 tagged OK，返回是否有变化。

- IDLE 期间的读不设 60 秒超时（安静正是目的），由 `max` 兜底；DONE 之后恢复正常超时。等待与读取用
  `select!`：读取可以取消，已读到的字节留在缓冲区里，不会丢。
- 服务器自己结束 IDLE（tagged OK）算正常结束（总是这样时后台同步改为轮询，见
  [后台同步](sync.md#后台同步与-idle)）；回 NO 是 `Error::Command`，后台同步改为轮询。IDLE 期间无法解析
  的行当作"有变化"。
- **顺带报告的变化。** 服务器可以在任何命令的答复里报告选中文件夹的变化，而且只说一次。连接层对每个
  答复记下 EXISTS（数量变了才算）、EXPUNGE、VANISHED，`Session` 打开文件夹时让它从头记起
  （`Connection::mailbox_opened`）：打开以来已有变化时 `idle` 立即返回 true，不发 IDLE。`Session::poll`
  是给不支持 IDLE 的服务器用的 NOOP 轮询，同样返回打开以来是否报告过变化；连接池等只需保活的地方用
  `Session::noop`，不看答复里的变化、也不做下面的 UID 查询。IDLE 和 `poll` 本身不发 FETCH，所以它们
  答复里的 FETCH（以及无法解析的行）都按变化处理；其余命令里的 FETCH 不算（那通常是自己的 FETCH 的答复），
  别的客户端同时改的 flags 要等下一次同步。同一份 EXISTS 也让 SEARCH 知道文件夹是否已空（空的不发 SEARCH），并用来核对搜索结果，见下一条。
- **搜索结果要对得上。** 例如同步问服务器“文件夹里有哪些邮件”（`UID SEARCH ALL`），答复里没有的本地邮件会被当成已删除；服务器只回了 `OK`、丢了 `* SEARCH` 那一行的话，照单全收就会把本地邮件全删掉。所以：
  - 每一条 `UID SEARCH` 都必须有一行 `* SEARCH`，没有就是 `Incomplete`。服务器说“什么都没找到”的方式是发一行不带号码的 `* SEARCH`（RFC 3501 §6.4.4、§7.2.5），只有 `OK` 分不清是没找到还是答复丢了。分页的搜索（MESSAGELIMIT）每一页单独检查，在合并之前：丢掉中间一页时，其余几页合起来并不是空的。
  - 有的服务器不守这一条：iCloud 没找到时只回 `OK`（2026-12-31 实测；QQ、Gmail、163、Outlook、Dovecot 都发空的 `* SEARCH`）。所以一条搜索没有 `* SEARCH` 时，先发一条肯定找不到的对照搜索 `UID SEARCH UID 4294967295`：对照也没有这一行，说明这台服务器就是这样说“没找到”的，按没找到处理；对照有 `* SEARCH` 这一行，说明服务器是会发的，刚才那条是丢了，`Incomplete`。只看这一行来没来，不看里面有什么：163 把这个 UID 当成 `*`，会报出最大的那封。结论记在这条连接上，只问一次（`Session::silent_when_none`）。不按服务器的名字判断：看的是这条连接上服务器实际怎么答。原来的搜索和对照同时丢了才会判错。
  - `ALL`：去重后的 UID 个数要等于搜索结束时的 EXISTS。搜索途中别的客户端删了邮件而服务器还没通知时也会对不上，这一次算 `Incomplete`，下次同步重新打开文件夹再问。个数相等不能证明集合完全正确，但少一封、多一封都能发现。
  - `UID *`（取最大的 UID）：文件夹不空时恰好一个。
  - `UID <集合>`（问这几封还在不在）：答复里不能有没问到的 UID。
  - 其余的搜索（按 Message-ID、`X-GM-MSGID`、文本、`UID n:*`）只有第一条检查：它们本来就可能什么都找不到，答复里少了几个 UID 也无从发现。
- **flags 变了的邮件。** IDLE 和 `poll` 期间的 FETCH 记下序号，随后的 EXPUNGE 让它们跟着前移（被删的那封去掉）。
  序号下一个 EXPUNGE 就可能变，而之后的下一条命令就可能带来 EXPUNGE，所以 `Session::idle` 和 `Session::poll`
  在结束时立即用 `FETCH <序号> (UID)` 换成 UID：按序号的 FETCH 期间服务器不许发 EXPUNGE
  （RFC 3501 §7.4.1），换出来的一定对。结果随 `Session::idle` 和 `Session::poll`
  一起返回：报告了变化时是 `Some(ChangedFlags)`，没有变化时是 `None`，这次之后的报告从零记起。
  说不清是哪几封时为 `ChangedFlags::Unknown`：IDLE 或 `poll` 期间有无法解析的行、超过一千封（不再逐个记）、
  有序号对不上的 VANISHED，或换 UID 的 FETCH 被拒绝。有 CONDSTORE 时不换、也是 `Unknown`：同步按 MODSEQ
  找出变化，用不上这些 UID，省一次往返。后台同步据此只拉这几封的 flags（见[后台同步](sync.md#后台同步与-idle)）。

## 连接池

按需操作（下载正文、附件、APPEND、`replay_pending`、打开文件夹时的同步）共用一个每账户最多 2 条空闲连接的小连接池；全量同步和后台同步则各自使用独立连接，确保打开邮件时不必排在同步任务后面。

职责分工与复用规则如下：

- **池本身与 keepalive**（`catmail-core/src/engine/pool.rs`）：实现每个账户的 `Pool`（挂在引擎的账户状态上）以及空闲连接保活任务，不依赖 `Engine` 本身。
- **连接借出与复用规则**（`catmail-core/src/engine/connection.rs`）：借出与校验逻辑写在 `with_session` 和 `on_session` 中（后台同步自己的连接也走 `on_session`）。"睡前建立的连接不再使用"（`usable`）只写一处，由 `on_session` 与两类 keepalive 共用；"只有致命错误才不放回池里"（`survives`）也只写一处，由 `with_session` 与保活用的 `NOOP`（`ping`，池连接与后台同步等待连接共用）共用。后台同步因为不把连接放回池里，只要某一步出任何错就会换掉连接，这是它自己的规则；而在等待期间发送 `NOOP` 被服务器拒绝时，连接仍按上述规则照常保留。

- 池里的连接一直保持可用，不设存活时间：每条放回池里的连接有自己的 keepalive 任务，闲置
  `EngineTuning::keepalive`（4 分钟）后取出来发一次 NOOP，成功（或只是被拒绝）就放回去，重新计时；
  连接已断开就关掉，下次请求直接新建连接，不必先在死连接上碰一次。间隔取 4 分钟，是因为以前按
  5 分钟丢弃闲置连接时，这么久的安静连接一直是好的；多数服务器自己踢掉闲置连接要久得多（Gmail 约 30
  分钟）。网易（Coremail）例外：60–70 秒没有命令就断开，约 3 分钟没有 NOOP 以外的命令也断开，池里的
  连接撑不到第一次 NOOP。没有为它单独调池子：省下登录的只有"上次用完 1–3 分钟内又要连接"这一段，
  按需下载在它上面很少见（#227）；后台同步的连接另有更短的 keepalive（见
  [后台同步](sync.md#后台同步与-idle)）。池里按"上次被请求用完的时刻"排，取的时候拿最近用过的那条（多半还开着要的文件夹），keepalive
  放回时保留这个时刻，不会把它排到前面。连接在等的时候被取走了，就 abort 它的任务，放回来时再起一个；任务按自己的 task id 认出
  它看管的那条连接。任务只弱引用引擎，引擎关闭后自行结束；账户删除时一并 abort。连接数不变：每账户仍最多 2 条。保活不设闲置
  上限：程序还在运行（托盘里也算），就要随时能打开邮件。
- 电脑睡眠前建立的连接不再用（`on_session` 按 `Engine::since_woke` 换掉，见
  [后台运行 / 系统睡眠与唤醒](background.md#系统睡眠与唤醒)）；keepalive 遇到这样的连接直接关掉，不发 NOOP。
  定时器按不计睡眠的时钟算，看不出睡过。
- 复用的连接已断开时（`Error::is_disconnected`，服务器或 NAT 关掉了空闲连接），换一条**新建**的
  连接重试一次（池里其余的多半也已断开）；新连接上的失败直接返回，被拒绝的命令不会再发一遍。
- **跳过重复 `EXAMINE` 的复用条件**：
  - **按需下载正文（`body::on_server`）**：当连接已经以只读方式（`EXAMINE`）打开了目标文件夹、本地 `UIDVALIDITY` 未变、且目标邮件的 `UID` 小于该连接打开时拿到的 `UIDNEXT` 时，复用当前状态，不再重复发 `EXAMINE`（`Session::examined`）。在 Gmail 上几乎所有邮件都在 All Mail，每封邮件可省下约 0.5 秒的一个往返。依据是 RFC 3501 §2.3.1.1：文件夹打开期间 `UIDVALIDITY` 不会改变；一旦服务器重建了该文件夹，就会直接断开连接（如 Dovecot 回 BYE），使池子重建连接并重新 `EXAMINE` 报出 `OutOfSync`。
    - **不复用的例外**：此前用可写方式（`SELECT`）打开过的连接不复用（只读操作始终限定在 `EXAMINE` 下进行）；如果目标 UID 不小于打开时的 `UIDNEXT`（或服务器未提供 `UIDNEXT`），也不复用，必须重新 `EXAMINE` 并刷新 `UIDNEXT`——实测 Gmail 在连接打开之后新到达的邮件，在服务器报告 `EXISTS` 之前直接发 `UID FETCH` 会什么也不回（2026-10-30 实测）。这样仅最新到达的邮件多花一次 `EXAMINE`（约 0.4 秒），同一批后续新邮件仍可复用；若复用时 `FETCH` 落空，也会重新 `EXAMINE` 再取一次（见[正文与附件 / 正确性](bodies.md#正确性)）。
  - **问服务器的搜索（`Session::examined_mailbox`）**：同样复用已 `EXAMINE` 的文件夹（搜索针对整个文件夹，不比较 `UIDNEXT`），但有两种情况例外，必须重新 `EXAMINE`：
    1. 服务器上次报告该文件夹为空（`Session` 对空文件夹不发 `SEARCH`，不发命令就永远收不到新邮件的 `EXISTS`）；
    2. 本地记录的 `UIDVALIDITY` 已经与连接打开时不同（说明同步线程先发现了文件夹重建；必须发一次 `EXAMINE` 让服务器按规范断开或返回新 `UIDVALIDITY`，否则每次都会被本地直接判为重建、一条命令都不发，导致一直搜不到）。
    - 在复用期间到达但服务器尚未报告的新邮件本次搜不到，下次即可搜到（服务器可能在任何命令回复里附带 `EXISTS`），这短暂窗口内的新邮件多半已被其他同步连接拉入本地，可以接受。
  - **同步与草稿上传**：仍然每次执行 `EXAMINE`，因为它们必须取得最新的 `EXISTS`、`UIDNEXT` 和 `HIGHESTMODSEQ`。
- 删除账户时关闭连接池（`Pool::close`）：在池子的锁内清空、并记下"已关闭"，之后放回的连接一律
  丢掉。放回也在这把锁内检查，所以不会有连接在账户删除后留在池里。

## 认证

`catmail_proto::Credentials { username, secret }` 是协议层看到的全部，IMAP 和 SMTP 共用。`secret` 是密码
（`Secret::Password`）或 OAuth 2.0 的 access token（`Secret::Bearer`），也决定怎么发：

- **密码**：IMAP 有 `AUTH=PLAIN` 就用 `AUTHENTICATE PLAIN`，否则 `LOGIN`（`LOGINDISABLED` 时报错）；SMTP 优先
  `AUTH PLAIN`，其次 `AUTH LOGIN`。
- **access token**：SASL XOAUTH2（`user=<用户名>^Aauth=Bearer <token>^A^A`），IMAP 要 `AUTH=XOAUTH2`，SMTP
  要 `AUTH` 里有 `XOAUTH2`，没有就报 `Unsupported("XOAUTH2")`，不改用别的方式发 token。拒绝时 Gmail 先回一个
  带原因（JSON）的挑战，IMAP 的 `+ …` 或 SMTP 的 `334 …`，要回一个空行才给 NO / 535；Exchange 直接拒绝。
  所以第一个之后的挑战，XOAUTH2 回空行，PLAIN 回 `*` 取消。

选哪个机制、它的初始应答、被拒后怎么回，都在 `Credentials::login` 给出的 SASL 机制值（`credentials.rs` 的
`Sasl`）里，IMAP 的 `AUTHENTICATE` 和 SMTP 的 `AUTH` 共用；两边只各自处理没有 SASL 机制时的密码（IMAP
`LOGIN`，SMTP `AUTH LOGIN`）。SMTP 在初始应答之后收到 334：内容为空是服务器要把应答单独再发一行（RFC 4954
两种都允许），否则是又一个挑战，按机制回答。

token 从哪来、怎么刷新、账户怎么记它，见 [OAuth 登录](oauth.md)；向服务商要 token 的那一半在
`catmail_proto::oauth`；引擎从它取 token、过期前刷新，前端只经门面登录、不碰 token。Microsoft 账户能用来发信的地址，
登录时从 Microsoft Graph 读（`catmail_proto::graph`，只读个人资料里的地址）。

IMAP 登录之后（PREAUTH 也一样）、打开任何邮箱之前，服务器的 CAPABILITY 里有 `ID` 就发一次
`ID ("name" "catmail" "version" "<版本>")`（RFC 2971）：网易邮箱（163、126、yeah.net，Coremail）对没发过
`ID` 的连接一律拒绝 EXAMINE / SELECT，回 `NO Unsafe Login`，登录本身却成功。只报名字和版本，不带操作系统等
信息。服务器怎么回都不影响登录：NO、BAD 或解析不了的回答都照常继续，没有 `ID` 能力就不发。放在
`Session::login` 里，所以每条连接都会发，不用每个调用方记着。

密码一路是 `secrecy::SecretString`（core 重新导出）：从 CLI / GUI 读入、`MailClient::add_account`、
`SecretStore`、`Credentials` 到 SASL 响应和 SMTP 的 AUTH 行（`Zeroizing`），`Debug` 输出不含它，释放时
清零。写给 socket 的副本发出后也清零；GUI 输入框里的文本不归我们管，这只是尽力而为：目标是不让密码散落在
日志和随手的格式化里，而不是对抗能读进程内存的人。

同步和发信在 `catmail-core/src/engine/connection.rs` 里从 keyring 读出账户的密码，组成 `Credentials`。

## TLS

`rustls`，crypto provider 用 `ring`（不用默认的 aws-lc-rs，Windows CI 不需要 cmake / NASM）。证书
校验用 `rustls-platform-verifier`，即操作系统的信任库与校验逻辑，企业内部 CA 与浏览器表现一致。
`MailClientBuilder::tls` 可以替换，例如 `TlsConfig::with_roots_only(<DER 证书>)` 只信任自签名证书；
接口只收字节，前端不需要依赖 rustls。

- `tls`：从第一个字节开始 TLS。
- `starttls`：服务器不支持就报错，绝不降级为明文；升级后丢弃明文阶段的一切状态（包括可能被注入的、
  跟在 `OK` 后面的字节）并重新获取 CAPABILITY；PREAUTH 视为不支持。SMTP 同理：丢掉缓冲区里的明文
  字节，重新 EHLO。
- `tls` / `plain` 下的 PREAUTH 问候表示已认证，`login` 直接返回。
- `plain`：明文，只用于本地测试服务器。
