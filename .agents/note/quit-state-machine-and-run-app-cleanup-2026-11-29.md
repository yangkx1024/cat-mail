# 退出状态机挪进 frontend，整理 run_app 外壳

- 日期：2026-11-29
- 类型：重构

## 背景

GUI 迁到 nsh 的 `run_app` 之后（见 `move-the-gui-onto-nsh-run-app-2026-11-29.md`），对这次的改动做了一轮复用、
简化、效率和修复深度的审查。找到的问题：
- 退出的判断散在外壳的六个函数和四个静态变量里，只有"最后一个窗口关了"那一条是 frontend 里有测试的纯函数，
  而且它的 `quitting` 参数已经恒为 false。
- 正常退出和平台直接结束各写了一份关闭引擎的流程。
- `clock.rs` 用的是 detached owner：开着常驻、每次重开主窗口都会泄漏一套 memo 和一个不停的 timer。
- 窗口的 owner 存了三份（`Locals.owner`、`ViewOwner`、`Composing.owner`）。
- `QuitReason::NoWindow` 没人用：主窗口打不开时应用什么也不做，一直跑着却没有窗口。

## 决策

- **退出做成 frontend 里的状态机**（`resident::Quit`，每一步返回 `Step`），外壳只负责执行，不再自己判断。
  考虑过只让 `after_last_window` 带上退出原因，但其余的判断（写信窗口关不了时取消、第二个信号、`quit_then`
  那一步什么时候丢掉）还会留在外壳里。用户选了状态机，从根上解决。
- `quit_then` 的那一步由状态机在 `Exit` 时交出去，不再放进跨线程的静态变量。平台直接结束应用（会话结束、
  Linux 的 SIGTERM）时不跑它；第二个信号会把状态推到 Exiting，之后写信窗口关好了也不会再走一次 `Exit`。
- **NoWindow**：nsh 的 `open_window` 只在不是桌面平台、或应用没有开窗口的权限时返回 `None`，这两样都不会变，
  所以主窗口开不了、又没有别的窗口时直接以 `no_window` 退出，不常驻。
- 窗口里起的任务统一归窗口内容的 owner（`shell::in_window`）。mailbox 的 `dynamic` 只在引擎打开时换一次，
  所以和窗口的 owner 一样长；唯一的差别是引擎还在打开时起的任务，以前归调用它的组件，现在归窗口。
- 列表的行要读的窗口状态，在列表里取一次（`rows::Rows`）；指针所在的行是列表自己的 signal，不再是窗口状态。
- 没做的：`OPENED`、`launch_for_test` 这些测试专用的东西（nsh-testing 拿不到窗口标题），
  `run_on_main_thread` 和 `on_main` 两种做法并存（时机不同，无头测试也依赖这个区别）。

## 方案

- `catmail-frontend/src/system/resident.rs`：`Quit<T>`、`Step<T>`；私有的 `runs_on` 代替了
  `after_last_window` / `AfterLastWindow`。新加的测试覆盖：写信窗口关好或关不了、重复要求退出、
  第二个信号、常驻、引擎打开失败、退出途中最后一个窗口没了、`no_window`。
- `shell/app.rs`：线程局部变量 `QUIT` 加上 `step` / `take`，代替了 `QUITTING`、`THEN`、`QUIT_REASON`、`HIDDEN`。
  `exit` 和 `finish` 共用 `shut_down`，正常退出时它跑在单独的线程上：停 MCP 服务可能要等进行中的请求，
  不能卡住引擎线程。窗口内容的搭建（窗口状态、Windows 上的 Ctrl+W）合成一份 `content`。`MAIN_OPEN` 和 `MAIN`
  经 `set_main` 一起改。`QuitRequestOptions::system` 去掉了 `cfg(macos)`：nsh 目前只在 macOS 上读它。
- `shell/locals.rs` 加 `in_window`，`shell/tasks.rs` 的 `in_view` 改用它，`clock.rs` 也是。
- 去掉每个窗口重复设的配色（`settings::follow`，根上的 `restyle` 已经设过）、转发用的 `stop_closing_all`、
  工具包 `presented` 的 `title` 参数。
- `shell/headless.rs`：找窗口用 nsh 的 `wait_until`，等窗口关掉用 `wait_for_gone`，等退出用 `next_change`，
  不再每 5 ms 睡一次。
- 文档：`background.md` 的退出一节和开机启动一节、`gui.md` 的状态一节（原来还写着 nsh 的 global）、AGENTS.md
  里 frontend 的职责。
- 验证：Linux 上 fmt、workspace clippy、全部测试通过；Windows（mingw）和 macOS 交叉 clippy 通过；deslop 三个
  平台都是 ok。在无头 weston 里跑了真实的 GTK 版：主窗口打开，SIGINT 走完退出流程，引擎关好，退出码 0。
