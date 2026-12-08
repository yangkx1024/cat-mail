# 慢写入测试改用暂停的时钟

- 日期：2026-12-08
- 类型：修复

## 背景

合并 #501 后 `main` 的 CI 在 macOS 上失败：`catmail-proto` 的 `a_slow_write_is_not_a_stalled_one` 写入报
`Timeout`。测试里服务器每 50 ms 读 16 KiB，一个 64 KiB 的写入片要 4 次读、约 200 ms，超时是 500 ms；用的是真实
时间，CI 机器忙时 `sleep` 睡过头，4 次累计超过 500 ms 就失败。和 #501 的改动无关。

## 决策

- 用 tokio 的暂停时钟（`start_paused = true`，dev-dependency 打开 `test-util`，`catmail-mcp` 已经这样用）：
  运行时空闲时时钟直接跳到下一个定时器，服务器的 50 ms 总是先于 500 ms 的超时到期，结果不再取决于机器快慢。
- 没有选择放宽数字（更长的超时或更短的间隔）：只是降低失败概率，测试也变慢。

## 方案

- `crates/catmail-proto/src/imap/connection.rs`：测试加 `start_paused = true`。
- `crates/catmail-proto/Cargo.toml`：dev-dependency 的 tokio 加 `test-util`。
- 验证：把 `Connection::write` 临时改成整个写入共用一个超时，测试仍然失败（`Timeout`），说明它还在检查
  "超时按写入片计算"。
