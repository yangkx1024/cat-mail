# 把 GUI 迁到 nsh 的 run_app（window model v2）

- 日期：2026-11-29
- 类型：重构

## 背景

`catmail-gui` 原来自己跑工具包的应用（`gtk::Application`、`NSApplication`、自己的 Win32 消息循环），每个窗口嵌一个
nsh 的 `AppView`、一个引擎：当时的 `run_app` 一个视图一个窗口、关窗就结束，而我们要写信窗口、关掉主窗口后常驻。
nsh 0.7 的 window model v2（longbridge/nsh#2307）让 `run_app` 的根成了一直活着的应用宿主，窗口由它打开。#413 做了
对照分析和 spike 清单，这次按能合并的标准迁移。

## 决策

- **一个引擎渲染所有窗口**，窗口用 `open_window` 打开（拿得到 `WindowRef`，好 `focus`、`close`），不用在根里声明
  `window()` 再维护一份列表。
- **窗口的状态改用 `shell::local`**（窗口内容的 context 里一个类型一个 signal），GUI 里的 `global::<T>` 全部机械替换。
  考虑过只改写信窗口用到的那些（约 60 处），主窗口的留作 global：但主窗口关了再开时 global 还留着上次的状态，
  toast、对话框计数、任务的 owner 这些共用模块也会在窗口之间串。全换的语义和原来"一个窗口一个引擎"一样。
- **窗口外的部分不动**：托盘、通知、唤醒、更新提醒照旧跑在工具包的主线程上（GLib 循环、main dispatch queue、
  Win32 消息循环在 `run_app` 下照样转）。只把窗口和退出流程搬到引擎线程上，两边用 `shell::in_app` 和
  `toolkit::invoke` / `run_on_main_thread` 来回。没有换成 nsh 的托盘、通知：Linux 上 nsh 的通知不走 portal，
  点击路径也没了（#413 缺口 3）；这一步只换外壳。
- **引擎在 `quit()` 之前关**：Windows 上 `run_app` 结束时直接结束进程。平台不问应用就结束时（会话结束、Linux 的
  SIGTERM）在 `on_app_quit` 里同步关。
- **Windows 的 Ctrl+Q**：nsh 只在应用菜单（菜单栏）的 Quit 项上接，又不让 `on_key` 绑，在 UI 线程上挂
  `WH_GETMESSAGE` hook 认出来。Ctrl+W 用 `on_key`。
- 文字大小：nsh 只在嵌入的 `AppView` 上有 `set_font_scale`。用户同意先跳过，设置暂不生效。

## 方案

- `shell/app.rs`（新）：`run_app` 的根 `Catmail`、主窗口和写信窗口、`QuitMode::Explicit`、`on_quit_request`、
  `on_reopen`、`on_app_quit`、退出流程、常驻、后来的启动交来的请求、跟随设置设 `set_tokens` / `set_color_scheme`。
- `shell/locals.rs`（新）：`local::<T>()`。`shell/mod.rs` 只剩进程级的设置、主题、MCP、对主窗口的请求和 `in_app` 队列。
- `gtk.rs`、`appkit.rs`、`win32.rs` 只剩主线程的部分：Linux 占用 app id、SIGHUP / SIGINT、失焦手势、Wayland 激活令牌、
  给每个窗口补 `.nsh-dark`（nsh 只在外观变化时加，暗色下新开窗口的菜单是亮色，用户手动发现）；
  macOS 在 `run_app` 前装通知 delegate、Sparkle、失焦 monitor、登录启动的判断，菜单栏改用 `set_application_menu`，
  激活策略；Windows 的 message-only 窗口（建好之前交的事排队）和 Ctrl+Q hook。删掉了 AppKit 的 `TerminateLater` 流程、
  Win32 的子类化与会话处理。
- 主窗口和写信窗口的入口从 `Root` 换成普通函数（`mailbox::window`、`composer::view`），不再经线程局部变量传开始。
  写信窗口关自己时在根上下一轮才关（`composer_closed`）：同步关会让它正在跑的任务在已销毁的 owner 下继续。
- 测试：`shell/headless.rs` 用一个 `Headless` 跑根和所有窗口，`TestWindow::at` 按窗口内容的 `test_id` 限定选择器；
  `ShellWindows` 删掉。对话框排在宿主视口里，视口设成主窗口大小。`form.rs` 的测试经 `locals::sharing` 共用窗口状态。
- 验证：Linux 上 fmt、workspace clippy、全部测试；Windows（mingw 交叉）clippy，wine 里 GUI 测试只剩已知的字体一项
  失败；macOS 交叉 clippy（C 依赖用假编译器，只做类型检查）。真实的 GTK 版在无头 weston 里跑过：主窗口打开、
  SIGINT 走完退出流程、第二次启动交接、`--background` 常驻后再打开、SIGTERM 由 nsh 结束时引擎照样关好。
  macOS、Windows 的真机行为和 Linux 的画面没看过（见 ROADMAP 的 ⚠️）。
