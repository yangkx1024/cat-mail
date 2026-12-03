# 修复 Sparkle 用不上增量包、重启后不开窗口

- 日期：2026-12-03
- 类型：修复

## 背景

v0.1.1 是第一个能从带 Sparkle 的版本（0.1.0）升级的版本。在真实更新源上从 0.1.0 升级时发现两个问题（#402）：

- Sparkle 先下增量包，0.5 秒后改下完整包。`Autoupdate` 在 os_log 里报 `No valid unarchiver was found`：下载下来的文件名是一串 UUID，没有扩展名。
- 升级前主窗口开着，重启后的新进程却按登录时启动处理（`launched opened=None at_login=true`），没有开窗口。

## 决策

- **增量包要带 `Content-Type`**：R2 返回增量包时没有 `Content-Type`，完整包有 `application/zip`。在本机用 URLSession 实际请求，增量包的 `suggestedFilename` 是 `Unknown`，完整包是原文件名。Sparkle 按下载文件的扩展名选解包方式，`.delta` 丢了就认不出，退回完整包。上传用的 `aws s3 sync` 按扩展名猜 `Content-Type`，不认识 `.delta` 就不设。所以上传时给 `*.delta` 单独传一遍，指定 `application/octet-stream`；`update-macos-feed.sh --check` 也要求列出的每个包都带 `Content-Type`，以后再漏能在发布时查出来。
- **增量包本身是对的**：用 Sparkle 2.10.1 的 `BinaryDelta apply` 把 R2 上的增量包离线打到 0.1.0 的完整包上，结果和 0.1.1 完整包里的 app 逐项一样（95 项的内容、符号链接、权限），`codesign`、`spctl` 都通过。所以只修上传，不动 `generate_appcast`。
- **Sparkle 的重启按原来的窗口状态打开**：Sparkle 重启的应用没有别的进程打开，和 `SMAppService.mainApp` 的登录项启动看起来一样，登录项开着时 `launched_at_login` 就当成登录时的启动。Apple Event 分不出这两种，所以由应用自己记：Sparkle 重启前（`updaterWillRelaunchApplication:`）在 user defaults 里写下当时有没有窗口和时间，下次启动先读它、读完删掉。
  - 有没有窗口看 activation policy：有窗口时是 regular，常驻时是 accessory（`appkit::resident` / `shown`）。和 GUI 的窗口状态无关，在 AppKit 这一层就能读到。
  - 只认两分钟内写下的：重启没成功时留下的记录，下一次启动读到也会删掉，但不照它做。
  - 放在 user defaults 而不是数据目录：只有 AppKit 这一层用，和引擎、数据目录都无关。

## 方案

- `.github/workflows/release.yml` 的 "Upload the feed" 先传 `*.delta`（`--content-type application/octet-stream`），再传其余的包、appcast，最后删除。
- `packaging/macos/update-macos-feed.sh --check` 读每个包的响应头时，同时检查 `Content-Length` 和 `Content-Type`。
- 新增 `crates/catmail-gui/src/shell/appkit/updater/relaunch.rs`：`relaunching`（delegate 调用，写记录并记日志）、`relaunched`（启动时调用，读出、删除、判断是否算数）。`appkit::hear_launch_end` 先看 `relaunched()`，没有才看 `launched_at_login()`。
- 文档：`docs/architecture/packaging.md`（macOS 更新源的上传和检查）、`docs/architecture/background.md`（怎么知道是登录时的启动）。

## 验证

- `--check` 对线上的源：改动前通过，改动后在 `catmail0.1.1-0.1.0.delta` 上报 "served without a Content-Type"。本机的 `wc` 会补空格，跑的时候换成去掉空格的 `wc`，模拟 CI 上的 GNU 工具。
- `relaunch::recent` 有单元测试。重启后的窗口状态要等下一个版本在签名包上真实升级时确认。
- R2 上已有的 `catmail0.1.1-0.1.0.delta` 要手动改元数据（`aws s3 cp` 到同一路径，`--content-type application/octet-stream --metadata-directive REPLACE`），0.1.0 的用户在这之前下载完整包。
