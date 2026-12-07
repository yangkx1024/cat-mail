# 检查备份时不 fsync，暂存的 blob 目录在 `ready` 之前同步

- 日期：2026-12-07
- 类型：修复

## 背景

恢复时备份里的每个 blob 都经 `BlobStore::put` 进暂存目录，`put` 逐个 fsync（#492）。实测十万个 blob（1.5 GB，
ext4，NVMe）：逐个 fsync 52 秒，不同步 4.6 秒，写完再逐个 fsync 34 秒，写完后一次 `syncfs` 5.3 秒。

对照代码还有两点：

- `restore --check`（`backup::check`）走同一条路，暂存在临时目录里，读完就删，这些 fsync 是白做的。
- `put` 同步了内容，没有同步 blob 改名进去的目录（`<root>/<前两位>/`），写 `ready` 时也只同步暂存目录本身。
  "`ready` 在，暂存就是完整的"靠的是文件系统的行为：断电后可能 `ready` 在而个别 blob 的目录项不在。

## 决策

- 只做三个系统都成立、不用另证落盘保证的两件事：`check` 不同步；`ready` 之前同步 blob 的目录。
- 恢复本身仍然逐个 fsync。把它换成最后一次同步要各系统各走一条路（Linux `syncfs`；macOS 逐个 `fsync(2)` 再一次
  `F_FULLFSYNC`；Windows 是 NT 层的 `NtFlushBuffersFileEx`），后两个没有实测，保证也要重新论证。常规邮箱在 Linux 上
  省的是几秒，恢复又很少做：不值得。macOS 上 `sync_all` 是 `F_FULLFSYNC`，可能慢得多，等真有人遇到再测。
- 不给 `put` 加参数：同步收到的正文必须逐个落盘，这个约定不该能被一个参数关掉。另加 `put_unsynced`，文档写明只给
  会被扔掉的 store 用。
- 是否保留暂存沿用 `Staging::secrets`（`None` 即只检查），不另加一个可能和它不一致的字段。

## 方案

- `catmail-store/src/blob.rs`：`put` 和新的 `put_unsynced` 共用私有的 `store(reader, durable)`；新增
  `BlobStore::sync_dirs`，Unix 上同步各分片目录再同步根目录，其他系统什么都不做（和 `backup::sync_dir` 一样）。
- `catmail-core/src/client/backup/restore.rs`：`read` 里只检查时用 `put_unsynced`；保留时在写 `ready` 之前调
  `sync_dirs`。
- `docs/architecture/backup.md` 恢复的第 4 步写了这两点和没改逐个 fsync 的原因。
- 测试：`an_unsynced_put_stores_what_a_put_does`（内容、哈希、去重和 `put` 一致，`sync_dirs` 在有 blob 和空的
  store 上都成功）。落盘与否测试里看不出来，没有能在不修时失败的测试；现有的备份恢复测试覆盖两条路径仍然正确。
