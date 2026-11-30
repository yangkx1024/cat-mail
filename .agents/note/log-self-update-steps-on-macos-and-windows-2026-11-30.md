# 自更新的日志补齐：macOS 记下 Sparkle 的过程，Windows 记下钩子进程和增量包

- 日期：2026-11-30
- 类型：功能

## 背景

[#426](https://github.com/yangkx1024/cat-mail/issues/426)：发布以后用户报告更新的问题，要能靠 `logs/catmail.log`
分析。Linux 的 portal 记得够；macOS 的文件里只有 "updater started"，过程都在 Sparkle 的 os_log 里；Windows 上
`Update.exe` 起的钩子进程在打开日志文件之前就结束，`on_restarted` 也在那之前，增量包还是完整包看不出来。

## 决策

- macOS：始终给 `SPUStandardUpdaterController` 一个 updater delegate，把原来只在 `CATMAIL_UPDATE_FEED` 时装的
  `FeedOverride` 并进去（没设时 `feedURLStringForUpdater:` 返回 nil）。
- "增量还是完整"记在 `didFindValidUpdate:` 和 `willDownloadUpdate:withRequest:` 两处。按 Sparkle 2.10.1 的源码
  （`SUAppcastDriver.preferredUpdateForRegularAppcastItem`），能用增量时首选项就是增量那一项，两个回调拿到的
  都是它；增量下载失败或打不上时 Sparkle 退回完整包、再调一次 `willDownloadUpdate:`，但不调
  `failedToDownloadUpdate:`，所以下载那一行也要带 `delta`。还没在签名包上实际看过。
- `didAbortWithError:` 对"没有更新"（`SUNoUpdateError`）也会调，这时不再记，原因已经在 `updaterDidNotFindUpdate:error:` 里。
- Windows 钩子进程：`launching` 接一个打开日志的闭包，只在第一个参数是 `--veloapp-…` 时调。没有把所有启动的
  `write_file` 提前：日志锁要在单实例抢到数据目录之后才拿，交接给已运行实例的启动不能写。
- `on_restarted` 在文件打开之前，不在钩子里记，留到 `install_downloaded`（文件已打开）里记。
- 不把 Sparkle 的 os_log 和 `Update.exe` 的日志搬进来，只在文档里写怎么拿。

## 方案

- `crates/catmail-gui/src/shell/appkit/updater/delegate.rs`（新）：updater delegate，各回调记一行；`updater.rs`
  去掉 `FeedOverride`，`Cargo.toml` 加 objc2-foundation 的 `NSError`、`NSDictionary`。
- `crates/catmail-frontend/src/system/update/windows.rs`：`launching(open_log)` 和 `is_hook()`（只认 Velopack 的
  四个钩子参数，用它的常量）；`install_downloaded` 记重启后的那次；"an update is out" 带 `base`、`deltas`；下载成败带耗时；`deltas_from` 去掉增量包时记一行。
- `crates/catmail-gui/src/main.rs`：数据目录的 `Config` 先算出来（还不 `?`：钩子没有数据目录也要跑），钩子进程用它打开日志。
- 文档：`logging.md` 新增"更新"一节（三个平台各记什么，Sparkle 的 os_log 和 `Update.exe` 的日志文件在哪），
  `packaging.md`、`background.md` 跟着改。
- 验证：Linux 的 clippy 和全部测试；mingw 交叉 clippy，wine 里跑 `system::update` 的测试；macOS 只做了交叉类型
  检查。Sparkle 回调的实际输出、`Update.exe` 日志文件的位置要在真机上确认。
