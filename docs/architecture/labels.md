# 位置与标签（Gmail）

[← 架构](../architecture.md)

> 状态：已实现。存储、协议、同步、操作队列与前端（GUI / CLI）均采用这套模型：Gmail 账户只同步三个位置，
> 一封邮件一行，移动和归档改的是标签，侧栏分开列出标签，邮件显示它带的用户标签。下文关于 Gmail 行为的
> 结论均已在真实账户上验证（见[验证结果](#验证结果)）。

## 目标

- **区分标签和文件夹。** 侧栏分开显示，邮件显示它带的标签。
- **一封邮件一行。** Gmail 上同一封邮件在 INBOX、"所有邮件"、"重要"里只有一行，搜索、计数、flags
  都不必再处理副本。

## 模型

`messages` 的一行是**服务器上的一封邮件**：它有且只有一个**位置**（文件夹, UIDVALIDITY, UID），另有零或
多个**标签**。`folders.kind` 区分两类邮箱：`location`（位置）和 `label`（标签）。

| | 普通 IMAP 账户 | Gmail 账户 |
|---|---|---|
| 位置 | 所有可选中的邮箱 | 只有 `\All`、`\Trash`、`\Junk` 三个 |
| 标签 | 无 | 其余邮箱：INBOX、已发送、草稿、重要、用户标签 |
| 一行的身份 | （文件夹, UID） | `X-GM-MSGID` |
| 同步哪些邮箱 | 所有位置 | 三个位置，FETCH 另带 `X-GM-MSGID X-GM-THRID X-GM-LABELS` |
| flags | 每行自己的 | 每行自己的（Gmail 的 flags 本来就属于邮件，不属于标签） |

- **只有一套模型。** 普通账户就是"没有标签"的特例，存储、同步、操作队列走同一套代码，差别只在两处：
  哪些邮箱是位置，FETCH 多带哪些属性。
- **普通账户上不合并副本。** 复制到两个文件夹的是两封邮件：flags 各自独立、可以分别删除，在服务器上
  就是这样。Message-ID 不可靠（可以没有，也可以重复），不能用来认定"同一封"。
- **Gmail 上也必须有位置。** UID 只在一个邮箱里有意义，操作要在某个邮箱里按 UID 执行。"所有邮件"包含
  除已删除、垃圾邮件之外的每一封，邮件留在里面时 UID 不变；已删除和垃圾邮件不在"所有邮件"里，所以是
  另外两个位置。`X-GM-MSGID` 在三个位置之间移动时不变。
- **UIDVALIDITY 规则只作用于位置，逻辑不变。** 标签邮箱不在本地同步，也不记录 UIDVALIDITY 和游标（即这一轮 UID 有效的代际）。任何持久化的本地数据只要指向远端 UID，仍然同时记录邮箱名与该邮箱的 UIDVALIDITY（草稿的远端副本见[下文](#草稿与已发送)）。
- **Gmail 账户的判定条件**：服务器具备 `X-GM-EXT-1` 能力，**并且** `LIST` 结果里包含 `\All`。不能仅凭有没有 `\All` 来认 Gmail：Dovecot 等普通服务器也能配置虚拟的 `\All` / `\Flagged` 邮箱，在那里它们只是汇总其他文件夹的普通位置，其中的邮件行会与原文件夹重复（因此普通账户的搜索默认排除 `all`、`flagged` 角色的文件夹）。
- **“所有邮件”在 IMAP 中隐藏时**（用户可在 Gmail 网页设置里关闭“在 IMAP 中显示”）：该邮箱不会出现在 `LIST` 中，尝试 `EXAMINE` 也会被拒（`NO [NONEXISTENT]`）。此时账户只能退回按普通账户同步，并在界面提示用户去 Gmail 里重新打开它：
  - **两个状态分开记录**：服务器本身是不是 Gmail（`accounts.gmail_server`，取决于是否具备 `X-GM-EXT-1`）是服务器的固有事实，每次连上（包括添加账户时的登录验证）即写库；账户当前如何建模（`accounts.mode`）要等同步执行 `LIST` 后才能确定，首次同步前为 `NULL`。
  - **派生“所有邮件被隐藏”**：`Account::all_mail_hidden` 由以上两者推导出（是 Gmail 服务器且处于普通模式），不在数据库另存。模式尚为 `NULL` 时不算隐藏，否则刚添加的 Gmail 账户在首次同步完成前就会误报提示。
  - **模式切换时的重建**：用户调整设置导致模式变化时，该账户的本地邮件像 UIDVALIDITY 变更那样整体重建，未回放的离线操作标记为 `conflict`。

## 存储

相关表结构定义在 `0001_init.sql` 中：

- `folders.kind`：`location` / `label`，对账文件夹时按上面的规则写入。`folders.listed`：LIST 里有没有它。
- `messages.gm_msgid`：可空，Gmail 账户上 `UNIQUE (account_id, gm_msgid)`。`X-GM-THRID` 存在
  `messages.gm_thrid`，还没有用到（会话分组见[存储](storage.md#邮件行)）。
- `message_labels (message_id, folder_id, account_id, list_date)`：主键 (message_id, folder_id)，到
  `messages`、`folders` 都用 `(id, account_id)` 复合外键。`list_date` 冗余一份邮件的排序键（日期不变），
  索引 `(folder_id, list_date, message_id)`：标签的翻页与文件夹一样是两次定位（见
  [存储 / 列表顺序与分页](storage.md#列表顺序与分页)），不必 JOIN 之后再排序。
- **计数**：标签的 `unread_count` / `total_count` 由 `message_labels` 的插入、删除触发器，以及
  `messages` 上 `\Seen` 变化时对它的每个标签更新，每次变化 O(标签数)。
- **`X-GM-LABELS` 到标签行。** 用户标签是 atom，就是 LIST 里的邮箱名（修改版 UTF-7），按 `remote_name`
  对应。系统标签是带引号的字符串（`"\\Inbox"`，解出来是 `\Inbox`），按角色对应：`\Inbox` → INBOX、
  `\Sent`、`\Draft` → `\Drafts`、`\Important`。在 Gmail 设置里被隐藏的标签不在 LIST 里，但仍出现在
  `X-GM-LABELS` 里：也建一行标签，`listed = 0`，界面不显示。用户以后让它显示时只改这个标记，不必重新
  拉一遍"所有邮件"的标签。
- **"已加星标"是 `\Flagged` 的视图**，不存标签行：Gmail 在邮件有 `\Flagged` 时才在 `X-GM-LABELS` 里列出
  `\Starred`，两者总是一致，再存一份就要在本地改 flags 时同步维护两处。列出它走部分索引
  `messages_flagged (account_id, list_date) WHERE flags & 2`，与文件夹一样是两次定位。
- **标签只显示"所有邮件"里的邮件。** 移到已删除、垃圾邮件的邮件保留标签行（移回时 Gmail 恢复这些标签），
  但标签和"已加星标"的列表、计数都不算它们，与 Gmail 网页版一致。视图 `all_mail` 给出"所有邮件"这个
  位置，列表、计数触发器都按它过滤。**这一点没有在真实账户上验证**（见[验证结果](#验证结果)）。
- **计数触发器**（`labels_count_*`）：当标签行增删、邮件增删、邮件的 `\Seen` / `\Flagged` 变化，或邮件进出“所有邮件”时，触发器会同步更新对应标签与“已加星标”的计数：
  - **删除顺序保证**：删除邮件行前（`BEFORE DELETE`）先删掉它的标签行，确保触发器执行时邮件行还在；同理，删除文件夹前先由触发器删掉其中的邮件，不依赖外键级联删除，保证位置文件夹在计数时依然有效。
  - **性能保证**：视图 `all_mail` 和 `starred` 各建有部分索引，每封邮件变化时的查询都能命中索引。
  - **全量重算时机**：触发器只关注标签关系和标记，不管文件夹的 `kind` 和角色变化。当对账发现文件夹的 `kind` 或角色变化（如账户模式切换），或者新出现了“已加星标”文件夹（之前在 IMAP 里隐藏，需要纳入已有的 `\Flagged` 邮件）时，会调用 `Folders::recount` 重算整个账户的计数；而新出现的“所有邮件”里尚无邮件，无需重算。
- **对账文件夹**：LIST 里不再列出的标签，若仍有邮件带着它则保留为隐藏标签（`listed = 0`），否则直接删除。位置变为标签时，按 `\Noselect` 的规则结束其 UIDVALIDITY 代际（清空邮件，未回放操作标为 `conflict`）；标签变为位置时，删掉它原有的标签行。
- **"重要"的角色**来自 LIST 属性 `\Important`（RFC 8457，`FolderRole::Important`）。`X-GM-LABELS` 里不认识的系统标签（不在 `\Inbox`、`\Sent`、`\Draft`、`\Important`、`\Starred` 之中）直接忽略；若系统标签找不到对应角色的文件夹（在 Gmail 设置中被隐藏），由于不知道它的邮箱名，同样忽略。若该邮箱后来重新显示，邮件的 MODSEQ 不会因此增加，因此对账时会清空各位置的 `HIGHESTMODSEQ`，让下次同步全量拉取一次 flags 和标签。
- **`X-GM-MSGID` 是无符号 64 位整数**，按位存入 SQLite 的 `INTEGER`（与 MODSEQ 相同），只作相等比较，不比较大小。

## 同步

代码在 `crates/catmail-core/src/sync/mod.rs`，其余通用同步流程与普通账户相同（见[同步](sync.md)）。

- **对账文件夹**：照常执行 `LIST`。同时具备 `X-GM-EXT-1` 且 `LIST` 含 `\All` 时进入 Gmail 模式（`sync::mode_of`）：`\All`、`\Trash`、`\Junk` 作为位置，其余可选中邮箱作为标签（`\Noselect` 的 `[Gmail]` 仍是不同步的层级节点）。Gmail 模式下不按名字猜角色，因为 Gmail 会通过 SPECIAL-USE 声明所有角色；如果强行猜测，当“已删除”在 IMAP 中被隐藏时，名为 `Trash` 的用户标签就会顶替它。标签邮箱不执行 `EXAMINE` 也不参与同步（`Folders::location_ids` 只返回位置），打开标签只是本地查询 `message_labels`。
- **模式变化**（`Accounts::set_mode` 报告变更）时，在对账的同一个事务里结束每个位置的 UIDVALIDITY 代际（`Db::end_generations`）。这是因为“一行代表什么”变了（从“每个位置一行”变成“每个 `X-GM-MSGID` 一行”），即使是两种模式下都作为位置的已删除和垃圾邮件，也必须重拉以补上 `X-GM-MSGID`。待回放操作全部标为 `conflict`。新账户首次同步时也是“从无到有”的模式变化，但此时本地尚无数据。
- **三个位置作为一个单元同步**：其他客户端将邮件移至已删除时，邮件会从“所有邮件”消失并以新 UID 出现在“已删除”中，而 `X-GM-MSGID` 保持不变。为了不把搬家当成删除重拉：
  - **先收新、后删旧**：各位置照常求差集、刷新 flags、拉取新邮件（`Items::Gmail`），但消失的 UID 先暂存在 `Unit` 中，三个位置全部拉完才统一删除（普通账户每个位置独立成单元，当场删除）。拉取新邮件时若 `X-GM-MSGID` 在本地已有一行，直接用 `Messages::upsert` 将该行更新为新的 `(位置, UID)`（在报告里记为新增），原有的正文、附件和全文索引随行保留。这样，先在新位置看到它，旧位置删除列表里自然就不再包含这封邮件。
  - **删除前核对一代与二次补漏**（`sync::finish`）：邮件可能在一个位置同步完之后才被移过去（例如从已删除移回“所有邮件”），其在目标位置的新 UID 一定不小于那里的 `UIDNEXT`。因此删除前先依次检查三个位置游标之后新到的邮件（无新邮件时只是一次 `EXAMINE`），拉取并搬走对应行，最多重复 `RECHECKS`（3）轮，直到某一轮三个位置都没有新邮件（或待删集合已全部搬空）。此时仍留在原处的消失邮件才确认删除；若达到 3 轮仍不断有新邮件，则本轮不删任何邮件，留给下次同步处理（下次条目数对不上会再次求差集）。删除前会再次核对位置的 UIDVALIDITY 仍是记录时的那一代，避免并发同步开启了新代际。
  - **不完整与本地移动中的保护**：只要任意一个位置未同步完整（被拒绝、拉邮件头时缺失或中途断线），本轮一个也不删，游标则照常更新（新邮件已安全落库）。正在本地移动的行（`uid` 为空，待回放操作指向原服务器位置）保持不动：在源位置看到它是正常情况，在其他位置看到则说明服务器已提前完成移动而本地队列尚未了结，此时本批记为不完整且不写游标，等回放结束后再同步。
  - **锁粒度**：完整同步中每个位置各自拿锁（见[锁](sync.md#锁)）；打开文件夹和后台同步的 INBOX 步骤则在整个单元期间持锁。已删除和垃圾邮件通常不大，开启 CONDSTORE 且无变化时只需一次 `EXAMINE`。
- **标签变化随 flags 一起拉取**：仅增删标签也会让邮件的 MODSEQ 增大，因此支持 CONDSTORE 时，一条 `UID FETCH 1:* (FLAGS X-GM-LABELS) (CHANGEDSINCE <modseq>)` 即可拿回两者变化。与 flags 相同，尚未回放的本地标签改动会叠加在服务器返回的标签之上（`Messages::set_labels`），防止刚归档还没回放时同步又把 INBOX 标签加回来。
- **删除检测**：Gmail 不支持 QRESYNC（拿不到 VANISHED），删除依然靠条数对不上时用 `UID SEARCH` 求差集（见[同步](sync.md#流程)）。
- **只在三个位置中 FETCH `X-GM-LABELS`**：如果在标签邮箱里执行 FETCH，Gmail 返回的列表不会包含该邮箱自身的标签（例如在 INBOX 里看不到 `\Inbox`，在“重要”里看不到 `\Important`）。
- **后台同步仍在 INBOX 上 IDLE**：在“所有邮件”上 IDLE 收不到任何标签变化（包括进出 INBOX），而在 INBOX 上能收到新邮件、flags 变动和进出 INBOX（`EXISTS` / `EXPUNGE`）。被唤醒后执行 `sync::sync_inbox` 同步三个位置，再重新 `EXAMINE INBOX` 继续 IDLE。因为 IDLE 报告的是 INBOX 这个标签邮箱的 UID（在位置里无意义），所以 flags 依赖 CONDSTORE 全量刷新变化部分，`CHANGEDSINCE` 会顺带取回其他标签的变化；与 INBOX 无关的纯标签改动则等下次完整同步。Gmail 大约每 30 秒推送一次，变化通常有二三十秒延迟。
- **打开文件夹**（`MailClient::sync_folder`）：在 Gmail 账户上无论打开哪个文件夹或标签，同步的都是三个位置；三个位置都在 `max_age` 内同步过才算新鲜。打开标签时，返回的报告是三个位置汇总的结果。
- **事件通知**：位置中的邮件变动后，除了位置自身，还需向所有展示这些邮件的标签（变动前后的标签，带 `\Flagged` 的还有“已加星标”）发出 `MessagesChanged`。`Messages` 会记录每次写入（插入、搬行、flags/标签改动、删除）影响到的标签列表（`touched_labels`，与本地改动共用 `messages::shown`），前端只需照常刷新当前正在看的视图即可。本地标记、移动、删除及回放被拒撤销时也走同一套逻辑（`PendingOps` 将展示该邮件的标签记入 `Touched`）。
- **搜索**：由于一封邮件只有一行，搜索不再按 Message-ID 合并。普通账户的搜索默认排除 `all`、`flagged` 角色的虚拟文件夹（除非用户在其中直接搜索），避免与原文件夹重复；Gmail 上“所有邮件”就是邮件所在的位置，照常参与搜索。在某个标签或“已加星标”内搜索时，范围与该视图的列表一致。

## 协议

- `Session::fetch_summaries` / `fetch_flags` 的 `Items::Gmail` 另带 `X-GM-MSGID X-GM-THRID X-GM-LABELS`
  （flags 只带 `X-GM-LABELS`）。请求过的项缺了与其他项一样算不完整：拉邮件头时这封邮件不返回，拉 flags
  时整条命令 `Incomplete`。标签放在 `FlagState::labels`，随 flags 一起走同一条存储路径
  （`Messages::update_flags`），`None` 表示没有拉，不动已存的标签。
- `Session::uid_store_labels`：`UID STORE <set> +X-GM-LABELS (…)` / `-X-GM-LABELS (…)`。系统标签按 flag
  的写法发（`\Inbox`），用户标签按 astring（必要时带引号或 literal）。"已加星标"不是标签，要求给它会返回
  `InvalidInput`，改用 `\Flagged`。
- `Session::uid_search_gm_msgid`：`UID SEARCH X-GM-MSGID <id>`。
- 没有 `X-GM-EXT-1`（`Session::is_gmail`）时，后两者返回 `Unsupported`；`Items::Gmail` 由调用方只在
  Gmail 账户的位置里使用。

## 操作队列

操作仍然绑定位置的（文件夹, UIDVALIDITY, UID），在 SELECT 下核对 op 自己记下的 UIDVALIDITY 后回放
（见[操作队列](op-queue.md)，代码在 `catmail-store/src/ops/` 与 `catmail-core/src/sync/ops.rs`）。

- **标签操作**（`MailClient::label_messages`，op 的 `kind = 'label'`）：本地立即改 `message_labels`，
  回放 `UID STORE <uid> +X-GM-LABELS (…)` / `-X-GM-LABELS (…)`，在邮件的位置里。与 flags 一样只记实际
  改变的标签，被拒绝时按同样的方式逆推撤销（按标签）。只加减，从不整体替换，被隐藏的标签不受影响。
  "已加星标"不是标签，要求给它会被拒绝，改用 `\Flagged`。
- **用户的动作变成哪些操作，由引擎决定**（`MovePlan`，在 types 里，前端用同一个函数判断能否归档、
  可以移到哪里；见[架构](../architecture.md#规则在引擎措辞在前端)）。移动要知道用户在哪个标签里看着这封
  邮件（`move_messages` 的 `shown_in`，搜索结果为空）：

  | 动作 | 普通账户 | Gmail |
  |---|---|---|
  | 归档 | MOVE 到归档 | 在"所有邮件"里的去掉 `\Inbox`，已删除、垃圾邮件里的不动 |
  | 移到某个标签 | MOVE | 加上目标标签，在标签里看时去掉这个标签（"已加星标"除外：星标是 flag） |
  | 移到"所有邮件" | MOVE | 在标签里看时去掉这个标签（从 INBOX 移过去就是归档） |
  | 删除 | MOVE 到已删除 | MOVE 到已删除（位置变化），标签不动 |
  | 在已删除里永久删除 | `\Deleted` + EXPUNGE | 同左，在已删除这个位置里 |
  | 移出已删除 / 垃圾邮件 | MOVE | MOVE 到"所有邮件"，移到标签的再加上目标标签 |
  | 移到"已加星标" | 无 | 拒绝：改为加星标 |
  | 加 / 去标签 | 无 | 标签操作；已删除 / 垃圾邮件里的邮件加 INBOX 是移到 INBOX（见下文） |

- **移到已删除 / 垃圾邮件**：Gmail 在移到已删除时会去掉 `\Inbox` 并保留 `\Important` 和用户标签；移到垃圾邮件时会去掉 `\Inbox` 和 `\Important`，仅保留用户标签。`MovePlan` 把这些隐含变化直接记为本次移动要去掉的标签：本地立即移除，并像普通标签操作一样入队，等移动成功后在新位置回放（服务器上其实已经去掉了，这条 `-X-GM-LABELS` 只是多发一次空操作）。这样本地能准确反映服务器行为：即使移动尚在途中用户就把邮件移回 INBOX，加回 `\Inbox` 也能正常入队；若移动被拒，这批操作会一起失败并撤销。
- **移出已删除 / 垃圾邮件要 MOVE 到“所有邮件”**：虽然 `MOVE` 到 INBOX 也能恢复邮件，但 `COPYUID` 返回的是 INBOX 这个标签邮箱里的 UID，而非邮件位置的 UID。只有 `MOVE` 到“所有邮件”，`COPYUID` 才是新位置的新 UID，本地同一行据此更新为新的 `(文件夹, UID)`，流程与普通账户完全一致。Gmail 上的多封 `MOVE` 按位置配对 `COPYUID`（RFC 4315）成立，目标 UID 有时会倒序列出。关于移出后的标签改动与规则：
  - **目标标签在 `MOVE` 之后追加**：用户在移动之后做的标签改动会排队等待该移动完成，随后随邮件改指新位置，并在同一次回放中接着执行（见[操作队列 / 回放](op-queue.md#回放)）；若移动被拒，后续标签改动也一并失败。
  - **绝不在已删除里给邮件加 `\Inbox`**：Gmail 收到该命令会立刻把邮件移出已删除并回到 INBOX，导致紧随其后的“已删除内 `\Deleted` + `EXPUNGE`”永久删除不到它。若移动途中用户又选择了永久删除，那些还在等待该移动完成的标签改动会直接删掉，不再回放。
  - **用户显式给已删除 / 垃圾邮件加 INBOX**：通过 `catmail label --add INBOX` 触发时（GUI 的标签对话框只列用户标签），`MovePlan::labelling` 直接按“移到 INBOX”处理，与服务器行为保持一致。至于用户标签和 `\Important` 的增减，则在原位置正常执行标签操作。
- **从不在标签邮箱里 `STORE \Deleted`**：Gmail 默认开启自动删除，`+\Deleted` 会立即触发 `EXPUNGE` 并只去掉该标签，邮件本身仍留在“所有邮件”里。因此所有普通操作都在邮件的位置邮箱里回放，去标签一律用 `-X-GM-LABELS`。唯一的例外是删除草稿的旧副本（见下文）。
- 早期按 Message-ID 查找副本的过渡机制已经移除：现在一封邮件只有一行，不再存在副本。

## 草稿与已发送

- **草稿**：`APPEND` 到草稿邮箱（Gmail 上是标签）时，`APPENDUID` 返回的是该标签邮箱的 UID 和 UIDVALIDITY，同时这封邮件在“所有邮件”里带有 `\Draft` 标签。草稿的远端副本仍记录 `(草稿邮箱, UIDVALIDITY, UID)`——标签邮箱在服务器上同样有 UID，只是本地不同步它。在草稿邮箱里执行 `\Deleted` + `EXPUNGE` 会彻底删除该草稿（“所有邮件”和已删除里都不再保留），因此现有的“按 UID 删除旧副本”机制照常可用。回放这条删除时，会核对操作自己记下的 UIDVALIDITY（因为本地的标签邮箱不存 UIDVALIDITY）；若 `SELECT` 后发现代际变了，该操作转为 `conflict`。
- **按 Message-ID 查找**（用于 `APPEND` 答复丢失后，或保存到已发送前的查重）：Gmail 的 `SEARCH HEADER` 按词匹配而非 RFC 3501 要求的子串匹配，但完整的 Message-ID（含尖括号）能精确搜到，现有查重逻辑可用。
- **已发送**：Gmail 会自动把经自家 SMTP 发出的邮件存入已发送，再执行 `APPEND` 会多出一份重复邮件。当服务器是 Gmail（`X-GM-EXT-1`，与账户模式无关）且发件身份使用同账户、同域名的 SMTP 发送时，跳过保存步骤；若身份经其他第三方 SMTP 服务器发信，Gmail 看不到该邮件，照常执行保存。这个默认猜测可在发件身份设置中由用户手动覆盖（见[发信 / 保存到 Sent](sending.md#保存到-sent)）。

## 界面

代码在 `catmail-gui`，详见 [GUI / 侧栏](gui.md#侧栏)；CLI 采用同一套展示规则，详见 [CLI / Gmail 的标签](cli.md#gmail-的标签)。

- **侧栏**：三个位置与带角色的系统标签（INBOX、已发送、草稿、重要）按角色顺序排在前面；没有角色的用户标签（`kind = label`）在其后单列一节“Labels”，按服务器层级缩进并使用标签图标。隐藏标签（`listed = 0`）在界面上不显示。
- **邮件的标签**：`MessageSummary.labels` 返回邮件携带的全部标签（列表、搜索和读信共用同一个查询，按 `message_labels` 主键一次查出）。前端只展示用户标签——系统标签（如 INBOX、Sent）代表邮件位于哪个系统视图，而不代表它属于什么分类。列表行在主题后最多展示两个标签，超出的合并为数字计数，且隐藏当前正在浏览的那个标签（因为该列表里的每一行都有它）；读信区则在主题下方完整显示所有用户标签。
- **加 / 去标签**：点击工具栏标签按钮或按 L 键打开“Labels”对话框，列出用户标签并勾选当前邮件已有的项。点击任意标签立即生效（调用 `label_messages`）且对话框保持打开；勾选状态随邮件当前的标签实时刷新（被服务器拒绝并撤销后也会同步回退），直到选中的不再是这封邮件才关闭对话框。如果用户在某个标签视图中去掉了这个标签，邮件会移出当前列表，界面像移动邮件那样自动选中下一封。
- **标签变更同步通知其他展示视图**：因为列表行会显示标签（例如在 INBOX 里给邮件加上 Work 标签，INBOX 的列表行就需要刷新），所以标签变动必须通知所有正在展示该邮件的列表：
  - **本地改动与撤销**：`PendingOps` 对每封邮件调用一次 `touch_shown` 记入 `Touched::shown`，并与实际发生位置或标签归属变动的 `Touched::folders` 分开——事件会发给两者，但文件夹删除期间的并发冲突拦截只检查后者。
  - **同步与回放清理**：同步拉到标签变更时在 `Messages::set_labels` 里调用 `note_shown`；回放清理失效的本地迁移行（无 COPYUID、UIDVALIDITY 变更或目标文件夹消失）时，标签随行一起被删，也会在 `drop_unplaced` 中预先记下受影响的视图。
- **移动之后邮件不一定离开列表**：在“所有邮件”里移到某个标签，或在 Work 标签里归档，该邮件仍在当前列表里。GUI 不自行预测结果，而是等改动提交后重读列表，邮件还在就保持原位、不跳到下一封（见 [GUI / 读与改](gui.md#读与改)）。归档按钮仅在归档确实会改变该邮件时才可用（由 `MovePlan::changes` 判断，例如不在 INBOX 的 Gmail 邮件归档不可用）。
- **“所有邮件”在 IMAP 中隐藏时**，侧栏账户名下方会显示一行提示，说明为什么标签变成了普通文件夹以及如何去 Gmail 开启。

## IMAP 库

`X-GM-*` 要靠协议层支持，这是改用 imap-proto 的原因之一，见 [IMAP / SMTP 连接](protocol.md#imap-库)。

## 验证结果

2026-10-24 用一个测试 Gmail 账户（默认设置：开启自动删除，删除时"存档"）验证，验证程序用 imap-proto
解析了全部答复，没有一行失败。

| 问题 | 结果 |
|---|---|
| 能力 | `X-GM-EXT-1`、`CONDSTORE`、`MOVE`、`UIDPLUS`、`UTF8=ACCEPT`、`ESEARCH`、`LIST-STATUS`、`LITERAL-`；没有 QRESYNC |
| LIST | 三个位置带 `\All` / `\Trash` / `\Junk`，另有 `\Sent`、`\Drafts`、`\Flagged`、`\Important`（RFC 8457）；`[Gmail]` 是 `\Noselect` |
| 只改标签时 MODSEQ | 变大，`CHANGEDSINCE` 拿得到 |
| IDLE | "所有邮件"：新邮件、flags、移到已删除，标签变化一概没有；INBOX：新邮件、flags、进出 INBOX。约每 30 秒推送一次 |
| 移到已删除 / 垃圾邮件 | `X-GM-MSGID` 不变；已删除去掉 `\Inbox`，垃圾邮件去掉 `\Inbox` 和 `\Important`，用户标签保留；移回后在"所有邮件"里得到新 UID，标签恢复 |
| `X-GM-LABELS` 的写法 | 系统标签是带引号的字符串（`"\\Inbox"`、`"\\Important"`、`"\\Starred"`、`"\\Draft"`），用户标签是 atom（修改版 UTF-7 的邮箱名）；`\Starred` 与 `\Flagged` 一致；在标签邮箱里 FETCH 不含这个邮箱自己的标签 |
| 草稿邮箱里 EXPUNGE | 草稿彻底删除 |
| 用户标签邮箱里 `\Deleted` | 自动删除下立即 EXPUNGE，只去掉这个标签 |
| 隐藏"所有邮件" / 标签 | 不在 LIST 里，EXAMINE 回 `NO [NONEXISTENT]`；隐藏的标签仍出现在 `X-GM-LABELS` 里 |
| 多封邮件的 MOVE | COPYUID 按位置配对正确，目标 UID 可能倒序列出（`359:362 337,336,335,334`） |
| `SEARCH HEADER` | 按词匹配，不是子串；完整的 Message-ID 能搜到 |
| 已删除里 `+X-GM-LABELS (\Inbox)`（2026-10-25） | 立即移出已删除（已删除里 EXPUNGE，回到 INBOX）；紧接着在已删除里 `\Deleted` + UID EXPUNGE 不再删到它，邮件留在 INBOX。不加这一步时同样的删除把它彻底删掉 |
| 已删除、垃圾邮件里加 / 去别的标签（2026-10-25） | 垃圾邮件里 `+\Inbox` 与已删除里相同；加用户标签、`\Important`，去用户标签，邮件都留在原处，只是标签变了 |

2026-10-25 同步接上之后（#127）用同一个账户手动验证（约 2750 封）：

| 行为 | 结果 |
|---|---|
| 首次同步 | 模式成为 Gmail，只 EXAMINE 三个位置；一封邮件一行（行数 = 三个位置之和，`X-GM-MSGID` 不重复），标签的计数与网页版一致 |
| 网页上移到已删除再移回 | 两次同步之间做完时，下次同步在"所有邮件"里以新 UID 看到同一个 `X-GM-MSGID`，原来那一行（行 id 不变）搬过去，下载过的正文仍在，不重新拉取 |
| 网页上只加 / 去标签 | 随 `CHANGEDSINCE` 拉到，报告为 updated，标签列表随之变化 |
| 后台同步 | GUI 开着时 INBOX 实时出现新邮件 |
| 在 Gmail 设置里隐藏"所有邮件" | 模式变为普通，"所有邮件"这一行删除，各标签成为普通文件夹、各存一份，计数与标签模式下相同；重新显示后回到 Gmail 模式，一封一行，计数复原 |

尚未实测的三点：

- 标签视图是否应包含已删除或垃圾邮件里的邮件（目前按 Gmail 网页版行为，不列出）。
- 经 Gmail SMTP 发出的邮件自动进已发送（Gmail 的公开行为，尚未在该测试账户上发信实测；即使猜测有误，用户也可以在发件身份设置中修改）。
- 非默认删除设置（如“移到已删除”或“立即永久删除”）下，在标签邮箱里执行 `\Deleted` 的行为——catmail 从不在标签邮箱里 `STORE \Deleted`，不依赖该行为。

## 实现状态

存储、协议（`imap-proto` 与 `X-GM-*`）、假服务器支持、按三个位置同步、标签操作队列以及 GUI / CLI 展示均已完成（#126–#129）。余下两项注意：

- `imap-proto` 目前仍通过 `[patch.crates-io]` 固定在 `main` 分支的提交，待 `0.18.0` 发布到 crates.io 后切回正式版（见 [IMAP 库](protocol.md#imap-库)，#130）。
- CI 中没有真实 Gmail 环境，与真实 Gmail 服务器交互的行为变化需手动验证。
