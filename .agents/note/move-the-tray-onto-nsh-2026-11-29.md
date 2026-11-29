# 托盘换成 nsh 的

- 日期：2026-11-29
- 类型：重构

## 背景

迁到 `run_app` 之后（#413），托盘还是三套自己的实现：Linux 用 ksni，macOS 自己建 `NSStatusItem`，Windows 自己调
`Shell_NotifyIconW`，都跑在工具包的主线程上，命令再经 `in_app` 转回根。以前不用 nsh 的托盘，是因为它挂在视图的
窗口上，常驻时没有视图；`run_app` 下根的宿主窗口一直在，这个理由没了。

## 决策

- **图标换成单色模板图**，由 nsh 按面板的颜色涂（用户接受不再是彩色的应用图标）。
- **未读数按平台分开显示**（用户从三种里选的）：macOS 写在图标旁边，Dock 上也有角标；Linux、Windows 挖空在图标
  右上角的角标里。放弃的两种：
  - 都学 macOS 只写在旁边：Windows 的通知区域不显示文字，Linux 上只有认 `XAyatanaLabel` 的面板（GNOME 的
    AppIndicator 扩展等）显示，KDE、Waybar 上只剩提示文字里有数字。
  - 有未读时换成带点的图标：看得出有信，看不出几封。
- **数字用自己的路径**（0–9 和"+"），不用 `<text>`：nsh 用系统字体画 SVG 里的文字，`sans-serif` 指向没装的字体时
  角标是空的（以前在 Ubuntu 上出过）。有角标时信封缩小放到左下角，角标周围挖一圈空隙，比直接盖在信封上留得住猫爪。
- **Dock 角标**用 nsh 的 `set_badge`，只在 macOS 上调（Linux、Windows 上它设启动器、任务栏的角标，数字已经在托盘图标
  上）。它写整数，Dock 上不再截成"99+"。
- **Linux 的亮暗**：nsh 只在设置托盘时按系统的亮暗涂一次，所以听 portal `color-scheme` 的变化，变了就重设托盘；
  颜色仍由 nsh 读，外壳不读值。启动时也读一次，回复到了就重设：portal 回复之前 nsh 用 GTK 自己的设置当系统的亮暗，
  很多桌面上它和 portal 不一致，登录自启动时 portal 刚被拉起、回复晚，第一次数完未读设的托盘就会一直是错的颜色
  （codex 的审查指出；`/simplify` 时一度去掉了这次读取）。nsh 启动时先发请求，portal 按顺序回复，我们的回复到时
  nsh 已经有值。已提上游 longbridge/nsh#3685。
- **Flatpak**：nsh 占用 `org.kde.StatusNotifierItem-<pid>-<n>`，以前 ksni 在 Flatpak 里用连接的唯一名注册、不占名字。
  manifest 加了 `--own-name=org.kde.StatusNotifierItem-2-1`（沙箱里应用的进程是 2，实测）；和别的 Flatpak 应用撞名
  的问题提给了上游 longbridge/nsh#3681。
- **代价**：Windows 上单击时不再当下拿前台（nsh 等命令到了根里再拿），"Open catmail" 不再是粗体；nsh 也不告诉应用
  桌面有没有托盘，所以总是数未读。

## 方案

- frontend `system::tray`：删掉 `linux.rs`（ksni）、`windows.rs`（Win32）、`macos.rs`（状态栏项）和 `TrayModel`（数放在
  signal 里，nsh 的 signal 自己跳过相同的值，一次只数一次用 `Coalesce`）；`badged` 改成单色角标和数字路径；
  `Panel::look` 一处给出两种样子（状态栏：数字在旁边；托盘：数字在图标上），单测两种都测。
  Windows 通知的图标常量搬到 `system::notifications::APP_ICON`，注册表里只给托盘用的 `read_dword` 删掉。
- gui `system/tray/`：`mod.rs` 在根里数未读，用 effect 调 `set_tray`；`linux.rs` 只剩 portal 亮暗变化的跟随。`shell::chose`
  在根里执行，`shell::show_at` 去掉了只有托盘传过的激活令牌参数；`Parts` 的 `stopped`（主线程，Windows 退出前拿掉图标）
  换成根里的 `engine_opened_in_app`；拿掉图标不用再做，nsh 退出时先关根的窗口，图标随它拿掉。
- 依赖：去掉 ksni；resvg 只在 Windows 上画通知的图标，不再开 `text`、`system-fonts`；`windows` crate 去掉只给托盘
  用的四个 feature。
- 文档：background.md 的"托盘"重写，gui.md、packaging.md、ROADMAP、AGENTS.md 等跟着改。
- 验证：
  - 新测试 `the_trays_new_message_brings_the_main_window_back_with_a_composer`：关掉主窗口后托盘的 New message 在根里
    执行，打开主窗口和写信窗口。frontend 的角标、两种样子、菜单有单测。
  - Linux 上以 `--background` 跑起来，从会话总线读到托盘项、菜单、提示文字和 16/24/32 像素的图标；把未读数临时设成 42，
    读到的图标里有角标和数字。
  - 启动时的亮暗：在单独的会话总线上放一个晚 0.8 秒才回复"暗色"的假 portal（GTK 默认亮色）。去掉启动时那次读取，
    图标停在黑色；加上后是白色；portal 立刻回复时两者都是白色。这个时序要真的 portal 和 nsh，没有写成自动测试。
  - Windows（mingw）和 macOS（只做类型检查）交叉跑了 clippy，Windows 的 frontend 测试在 wine 里过了。
  - ⚠️ 还没在 Windows、macOS 真机上看过，Flatpak 包没有重新打。
