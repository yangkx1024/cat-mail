# 图形界面接上 nsh 的 Windows 后端

- 日期：2026-11-28
- 类型：功能

## 背景

nsh 0.7.2 有 Windows 后端（`nsh-platform-windows`：Win32、Direct2D、DirectWrite、WebView2），`catmail-gui` 一直没接：
Windows 上只编译一个说明不支持就退出的 `main`，用户只有 CLI。M6 要做 Windows 图形界面，第一步是外壳。

## 决策

- **直接用 nsh 的顶层窗口**：`AppView::new(None, …)` 自己就是一个顶层窗口，标题栏、深色外观、先画再显示都是 nsh 的。
  考虑过自己建外框、把 `AppView` 作为子窗口嵌进去（文档里的嵌入方式），能完全控制关窗和尺寸，但标题栏外观、
  `current_window().set` 的窗口属性就得自己再做一遍，放弃。nsh 少的（关窗前问应用、最小尺寸、窗口没了的通知）用
  `SetWindowSubclass` 补上。
- **自己的消息循环**，不用 nsh 的 `run_app`（一个视图一个窗口、窗口关了就结束）。nsh 在最后一个窗口销毁时
  `PostQuitMessage`，外壳的循环不理 `WM_QUIT`，常驻由外壳决定。
- **主线程的任务放进队列**，隐藏窗口只收一条叫醒的消息：一开始打算把闭包指针放进 `LPARAM`，但任何进程都能给顶层
  窗口发消息（广播也会到），会把任意值当指针解引用。
- **主线程是外壳开的线程**，照 nsh 的 `run_app`：进程由第一个线程结束，主线程停着，nsh 按线程缓存的图形资源不析构
  （析构会在 loader lock 下挂住，或在 `ExitProcess` 里给出错误的退出码）。
- **会话结束**：nsh 在 `WM_ENDSESSION` 里停掉每个视图，所以写信窗口要在 `WM_QUERYENDSESSION` 里就存完：外壳在隐藏
  窗口（顶层、不显示，所以收得到）里像 Ctrl+Q 那样退出，嵌套地跑消息循环等它，最多 4 秒；关不了就答不可以，对应
  macOS 上注销被取消。用户强制时在 `WM_ENDSESSION` 里立即退出、关引擎。
- **Ctrl+W / Ctrl+Q** 在消息循环分发之前认出来（nsh 没有给外壳的快捷键入口）。
- **系统唤醒**用电源管理的回调（`PowerRegisterSuspendResumeNotification`），不依赖外壳的窗口，和 Linux、macOS 一样
  自成一体。
- **托盘、通知先放平台占位**（没有托盘项、不监听），共享代码照常编译；把模块整个 `cfg` 掉会让外壳里给它们用的
  函数在 Windows 上全成死代码。托盘是 #109，通知、开机启动、打包留给后面。

## 方案

- 新增 `crates/catmail-gui/src/shell/win32.rs`：`on_ui_thread`、隐藏窗口（任务队列、定时器、会话结束）、消息循环与
  快捷键、窗口子类化。
- `shell/mod.rs`：每个工具包都有 `on_ui_thread`（GTK、AppKit、无头直接在当前线程跑），`run` 不带 `cfg`；"立即退出"
  抽成 `quit_at_once`，第二个信号和 `WM_ENDSESSION` 共用；Ctrl+C 的处理 macOS 与 Windows 共用（`quit_on_ctrlc`）；
  窗口初始尺寸经 `AppOptions::size` 交给 nsh。会话结束是否被写信窗口取消，从退出状态（`QUITTING`）读出，不另记。
- 再次启动时让在跑的应用拿到前台（`AllowSetForegroundWindow`）放在 frontend 的单实例交接里（`instance::hand`），
  和 Linux 的激活令牌在同一层。
- `main.rs` 放开 Windows，release 构建用 GUI 子系统。
- `system/wake.rs` 加 Windows；`system/tray/windows.rs`、`system/new_mail/windows.rs` 是占位；无头测试的 `Os` 在 Windows
  上是 `Windows`。
- CI：Windows 上桌面应用也要跑，PR 也跑 Windows 的测试（之前只在 `main` 上跑）；AGENTS.md 随之改。
- `.deslop-please.allow` 去掉两条已经修好的（`Clock::hours`、`Image::bytes`，与本改动无关，顺手收紧）。
- 依赖：`nsh-platform-windows`（`webview`、`svg`，不带默认特性）、`windows` 0.62（与 nsh 同版本）。
- 验证：Windows 目标（`x86_64-pc-windows-gnu`，mingw 交叉）clippy 通过；测试二进制在 wine 下跑，消息循环的新测试
  （任务、定时器、不理 nsh 的 `WM_QUIT`、`end`）和全部窗口测试通过，只有托盘字体测试因为 wine 前缀里没有字体失败。
  Linux 上 fmt、clippy、全量测试、`cargo deny`、`scripts/deslop.sh` 通过。frontend 的单实例测试在 wine 下失败
  （wine 不支持 AF_UNIX，`WSAEAFNOSUPPORT`），与本改动无关。真机上的窗口、WebView2 正文、注销流程还
  没有验证。
