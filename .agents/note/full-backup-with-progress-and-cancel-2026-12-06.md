# 完整备份，带进度与取消

- 日期：2026-12-06
- 类型：功能

## 背景

- 设置备份恢复后邮件要从服务器重新同步，正文按每日预算重新预取：大邮箱要几天才回到原样，期间搜索不全。
- 这是[备份与恢复](../../docs/architecture/backup.md)的第 4 期：备份可以带上本机保存的邮件（`--full`），
  这样的文件和数据目录差不多大，写和读都要几分钟，所以要有进度、能取消。

## 决策

- **一种格式，多一个范围**：`BackupOptions::scope`（`BackupScope::Full`）。完整备份里的库是 `VACUUM INTO` 出来的
  整库快照（`Store::snapshot_full`），原样带走游标、`pending_ops` 和计数；恢复不分两条路，暂存时该做的
  （扣下发件箱、键名比对）照做，之后的同步照"离线了一阵的设备"追上。清单多一个 `counts.messages`。
- **进度和取消是一个句柄**：`backup::Job`，发起的人自己建、自己留着。`MailClient::back_up` 和恢复的入口
  （`MailClient::stage_restore`、`MailClientBuilder::restore` / `stage_restore`、`backup::check`）各多一个参数；
  不放进 `BackupOptions`：选项是能复制、能重用的数据，带着同一个取消标志重试会立刻失败。
  - 进度是字节数：备份按读进 tar 的库和 blob 算，恢复按从文件读出的算；只按 1/200 一步公布
    （`tokio::sync::watch`，`progress_after` 不需要 runtime）。快照期间没有总数，是 `None`。
  - 取消是标志：每读一块之前看，`VACUUM INTO` 用 SQLite 的 progress handler 看（rusqlite 开了 `hooks`）。结果
    一律是 `Error::Cancelled`，清理走失败时原有的路。备份在写完并 fsync 之后、改名之前，恢复在写 `ready`
    前最后看一次，之后的取消不算数：前端只认结果。恢复时校验库（`Store::check`）也装 progress handler：几 GB
    的库 `integrity_check` 要一阵子。
  - 考虑过回调（`Fn(Progress)`）：会在引擎的阻塞线程上调进前端，GUI 还得自己转回主线程。考虑过只给备份做、
    恢复不做：带邮件的备份恢复同样要几分钟，确认之后界面毫无动静。
- **GC 的"钉住"不再一直拿着锁**：设置备份一两秒，拿着 GC 锁的读锁没事；完整备份几分钟，这期间来的 GC 等
  写锁，而 std 的 `RwLock` 让等着的写者挡住后来的读者，`put`、`refresh`（存正文）就跟着停到备份结束。改成
  计数：`pinned` 在读锁下加一，GC 在写锁下删每个 blob 之前看计数，不为零就不删，留给下一轮。
- **完整备份用最快的 gzip 级别**：邮件多半是压不动的东西（图片、附件），默认级别的时间花在白试上；设置备份
  照旧。读的一方不受影响。
- **原地写先在别处写完整**：Flatpak 那条原地写的路以前一开始就把文件截空，现在取消是用户随手能做的事，会把
  已有的那份备份毁掉。改成先写到数据目录的临时文件，写完、没取消才拷进目标；只有那次拷贝失败才删掉目标。
- 默认文件名带时刻（`catmail-2026-12-06-093015.catmailbackup`，`backup::file_name()`，CLI 和应用共用）：只有日期
  的话一天里第二份就重名。
- Linux 上保存对话框不带文件类型过滤器：GTK 的对话框会给已经带后缀的名字再加一次后缀
  （`.catmailbackup.catmailbackup`）。
- 进度条用 `nsh_base::progress`（读屏能读到进度），不自己拿两个 view 画。
- 完整备份带着 `pending_ops`，回放一个原机器已经做完的删除，在没有 UIDPLUS 的服务器上会 EXPUNGE 整个邮箱：
  是回放本来就有的问题，没在这里改：#494。
- **CLI**：`backup --full`；`backup`、`restore`、`restore --check` 在 stderr 是终端时显示一行进度，Ctrl-C / SIGTERM
  取消后等引擎收拾完再退出，说明什么都没写（没恢复）。`--json` 的清单多 `messages`。
- **GUI**：备份的选项对话框多一个"包含已下载的邮件"开关（和密码一样每次问、不记）。进度对话框只给带邮件的
  备份（`settings::backup::takes_a_while`），写和读共用：标题、进度条、Cancel；取消不提示、不算错。恢复的
  确认对话框说明邮件是随备份来还是从服务器取回。设置页的说明、四种语言的文案一并改。
  恢复的对话框在暂存结束时就收起（根任务告诉窗口一声），不等写回设置和重启：那之后 Cancel 已经停不了什么。
- 恢复时每个 blob 一次 fsync（`BlobStore::put`）在带邮件的备份上会很慢，没在这里改：#492。
- **隐私政策**加一句：自己做的备份文件只有在选择包含时才带已下载邮件的拷贝，存在自己选的位置。

## 方案

- `catmail-types`：`BackupCounts::messages`，`BackupScope` 有了默认值（`Settings`）。
- `catmail-store`：`Store::snapshot_full`（`schema/backup.rs`）；`BlobStore::pinned` 改成计数（`blob.rs`）；
  `Db::backup_counts` 数邮件。
- `catmail-core`：`client/backup/job.rs`（`Job`、`Progress`、`Counted`）；`write.rs` 按范围取快照、经 `Job` 读库
  和 blob；`restore.rs` 的 `Staging::job`；`Storage::snapshot` 代替 `snapshot_settings`；`Error::Cancelled` 的
  说明。
- `catmail-cli`：`cmd/backup.rs` 的 `--full`、`followed`、`progress_line`；`main::interrupted` 给它用。
- `catmail-frontend`：`settings/backup.rs` 的 `scope`、`takes_a_while`、两个标题，确认对话框的 `mail` 参数。
- `catmail-gui`：`windows/backup.rs` 的 `Following`、`progress_dialog`、选项里的开关；`form::progress`；主窗口和
  库打不开的那一页都挂上进度对话框。
- 测试：store 的完整快照（逐表行数、游标、一个文件、`auto_vacuum`）、中途停下、钉住期间 GC 不删不等；
  `job.rs` 三个单元测试；`tests/lifecycle/backup.rs` 的完整备份往返（不问服务器就有邮件、原文和待回放的改动，
  同步后追上，进度走到头）和取消（两种范围的备份、暂存、`check`、`restore` 都不留东西）；CLI 的 `--full` 往返和
  进度行；frontend 的文案；GUI headless 三个（带邮件备份、备份中取消、恢复带邮件的备份）。取消那个测试让目标
  是一个 FIFO、放在不能建文件的目录里，备份停在开始写的地方，不靠计时。
- 文档：`docs/architecture/` 的 backup、storage、cli、gui 和总览；网站四种语言的备份指南、命令行、设置和隐私
  政策；CHANGELOG 里已有的备份条目。
