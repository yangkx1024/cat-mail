# Verify search answers

- Date: 2026-12-31
- Type: fix

## Background

#603。同步问服务器“文件夹里有哪些邮件”（`UID SEARCH ALL`），答复里没有的本地邮件当成已删除。服务器只回 `OK`、丢了 `* SEARCH` 那一行时，我们得到一个空列表，本地邮件就被全删了。#600 只拦住了“`ALL` 全空”这一种。

用假服务器复现过的还有：邮箱有 UID 1–8，服务器每次最多处理 3 封（MESSAGELIMIT），只丢中间一页的 `* SEARCH 3 4 5`，`uid_search_all` 返回 `[1, 2, 6, 7, 8]`，3、4、5 被当成已删除。合并后的结果不是空的，所以“结果是否为空”查不出来。

同一个搜索函数还用在别处，漏掉答复时各有后果：

- 移动的 COPY 答复丢了之后，用 `UID n:*` 看目标文件夹里到了什么。没看到副本就会再 COPY 一次。
- Gmail 上一个位置变了之后的补充同步，同样用 `UID n:*`。没看到新邮件却推进了游标，这封邮件以后不会再来。
- 下载正文时服务器没给内容，用 `UID <uid>` 问它还在不在。答复空就把本地这封删掉。

## Decisions

- **每一条 `UID SEARCH` 都要有 `* SEARCH`，在合并各页之前检查。** RFC 3501 要求服务器发这一行，没找到时不带号码；只有 `OK` 分不清“没找到”和“答复丢了”。所有搜索都这样，包括本来就可能找不到的（按 Message-ID、文本）。
- **不发这一行的服务器，用一条对照搜索认出来。** 实测 iCloud 没找到时只回 `OK`（见下表），照上一条它每次“没找到”都成了错误。做法：一条搜索没有 `* SEARCH` 时，发 `UID SEARCH UID 4294967295`（没有邮件会有这个 UID）。对照也没有这一行，这台服务器就是这样的，按没找到处理；对照有这一行，刚才那条是丢了。这条对照在五家上都发过：QQ、Gmail、Outlook 回空的 `* SEARCH`，iCloud 只回 `OK`，163 把这个 UID 当成 `*`、回了最大的那封。所以只看这一行来没来，不看里面有什么。结论记在连接上，只问一次。放弃的两种：按服务器的名字放宽（别的同类服务器要等出了问题才知道；iCloud 这样也可能只是这个账户当时的状态）；除 `ALL` 外一律接受没有这一行（在守规矩的服务器上也放弃了检查）。项目里文本搜索已经用同样的办法判断服务器是否真的按文字过滤。
- **`ALL` 按严格相等对账**：去重后的个数等于搜索结束时的 EXISTS。考虑过“不少于”，放弃了：多出来的 UID 同样说明答复不可信。代价是搜索途中别人删了邮件、服务器还没通知时会对不上一次；`Incomplete` 不致命，下次同步重新打开文件夹再问。
- **`UID *`** 在非空的文件夹里恰好一个；**`UID <集合>`** 的答复不能有没问到的 UID。
- **没有给 `UID n:*` 加“非空文件夹里不能为空”的检查。** 按规范它总会匹配最大的那封，但 QQ 不这样：`n` 比最大的 UID 大时它回空的 `* SEARCH`。加了这条，QQ 上每次“没有新邮件”都会变成错误。
- **没有给 `UID <集合>` 加对照项**（一并问 `*`，让诚实的答复永远不空）。它能防服务器明确地回一个空结果，但和“答复里不能有没问到的 UID”冲突，而且前一条检查已经拦住了丢答复的情况。
- **回放里丢了搜索答复，操作记为失败，不自动重试。** 这是回放对“服务器的答复不完整”一贯的处理：原件留着，用户在待同步的操作里看到它。这次没有改。

### 真实服务器怎么答

2026-12-31 在非空的文件夹上只读地问过：

| | QQ | Gmail | 163 | Outlook |
|---|---|---|---|---|
| 没找到（Message-ID、主题） | 空的 `* SEARCH` | 空的 `* SEARCH` | 空的 `* SEARCH` | 空的 `* SEARCH` |
| `ALL` 的个数等于 EXISTS | 是 | 是 | 是 | 是 |
| `UID *` | 空的 `* SEARCH` | 最大的一个 | 最大的一个 | `BAD` |
| `UID <比最大的还大>:*` | 空的 `* SEARCH` | 最大的一个 | 最大的一个 | 最大的一个 |
| `UID <有的>,<没有的>` | 只有有的那个 | 同左 | 同左 | 同左 |

- `UID *` 在 QQ 和 Outlook 上得不到最大的 UID。我们只在服务器不给 UIDNEXT 时才发它（163 这样的），这两家都给，所以碰不到；真碰到了，现在是 `Incomplete` 或命令被拒绝，以前是把非空的文件夹当成空的。
- **iCloud 没找到时不发 `* SEARCH`，只回 `OK`。** 在一个只有一封邮件的文件夹上试过：按 Message-ID、主题、文本找不到，`UID <不存在的>`，`UID <超出范围>:*`，都没有这一行；找得到时正常发。`UID *` 被它拒绝（`BAD Parse Error`）。`ALL` 的个数等于 EXISTS。

## Implementation

- `crates/catmail-proto/src/imap/session.rs`：`execute_below` 的 `lossy: bool` 换成 `Answer`（`Lossy` / `Whole` / `Search`），每一页合并前按它检查；`uid_search` 用 `Answer::Search`。`uid_search_all`、`last_uid`、`uid_search_uids` 各自核对结果（`answered`）。
- `Session::says_nothing_found`：对照搜索，结论存在 `silent_when_none`。
- `crates/catmail-testkit`：故障 `search_hides`（每次 `SEARCH` 少报这些 UID）、`search_adds`（多报）和 `silent_empty_search`（没找到时不发 `* SEARCH`）。
- 测试，去掉修复后都失败：
  - 会话层：`a_search_without_its_answer_found_nothing_we_know_of`（只有 `OK`，和明确的零结果）、`an_answer_that_cant_be_right_is_not_taken`（少报、多报；搜索途中到达和被删）、`a_lost_page_of_a_search_is_noticed`（分页的首页、中间页、末页）。
  - 不发空结果的服务器：`a_server_silent_on_empty_searches_is_taken_at_its_word`（照常搜索，对照只问一次，`ALL` 仍要对得上）、`a_message_gone_from_a_server_silent_on_empty_searches_is_forgotten`。
  - 引擎：同步时少报一封不删本地邮件（`unparsable_answers_never_delete_local_state`）；不重复 COPY（`a_copy_is_not_made_again_when_the_search_for_it_is_lost`）；补充同步不推进游标（`a_lost_search_does_not_pass_for_no_new_mail`）；下载正文时不删本地邮件（`nothing_from_a_folder_open_from_before_opens_it_again`）。
- `docs/architecture/protocol.md`：新增“搜索结果要对得上”。
