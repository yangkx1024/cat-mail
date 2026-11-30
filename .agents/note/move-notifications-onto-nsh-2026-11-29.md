# 新邮件通知换成 nsh 的（macOS、Windows）

- 日期：2026-11-29
- 类型：重构

## 背景

#413 清单里剩下的"通知"一项：迁到 `run_app` 之后，新邮件通知还是各平台自己的实现，跑在工具包的主线程上：
macOS 自己做 `UNUserNotificationCenter` 的 delegate，Windows 自己调 WinRT 的 toast、注册 COM 类和注册表。当初
不用 nsh 的，是因为它的通知挂在视图上，常驻时没有视图；`run_app` 下根一直在，这个理由没了（托盘已在 #417 换过）。

## 决策

- **macOS、Windows 用 nsh 的**（`show_notification`、`next_notification_press`、`request_notification_permission`）。
  nsh 的 `run_app` 在应用完成启动之前设好 delegate、在 UI 线程上注册 toast 的 COM 类，点击通知启动应用时那次点击
  由 nsh 留到应用来听，和我们自己做的一样。
- **Linux 留用 `GNotification`**：nsh 的直接调 `org.freedesktop.Notifications`，不走 portal，Flatpak 里要另开
  `--talk-name`，GNOME Shell 和 portal 的 `ActivateAction` 点击也回不到应用。`run_app` 下 GNotification 照样能用
  （从 `gio::Application::default()` 拿 nsh 建的应用），所以不倒退。gui.md 的"升级 nsh 时核对"记了换过去的条件。
- **整条管线搬进根**（订阅、攒 1 秒、重读、发出），和托盘一样在 `Parts::engine_opened_in_app` 里启动；Linux 只把
  发出和装 action 交回 GTK 的线程。攒改用 nsh 的 `timer`，于是外壳的 `sleep` 和四个工具包的 `after`（Win32 的计时器、
  无头外壳的计时器）都没人用了，一起删掉。
- **点击的分派**：根从启动起等 nsh 的点击，先问工具包要不要（macOS 上 Sparkle 的更新提醒也是 nsh 的通知，id
  `update`，由 `updater::pressed` 认领），不要的交给 `Parts::notification_pressed`，即 `new_mail::pressed`：外壳不认识
  新邮件的 tag，以后有别的通知也不用在外壳里加分支。Linux 的 action 直接调 `new_mail::pressed`。考虑过让 macOS 的
  提醒继续用自己的通知中心：两个 delegate 只能有一个，nsh 只在没有 delegate 时装自己的，留着自己的就收不到 nsh 通知的
  点击。
- **Windows 的图标**：nsh 用同一个 `AppOptions::icon`（`.ico`）给窗口和 toast 的 `IconUri`。以前 toast 用 96 像素
  PNG，窗口没有图标（exe 没有图标资源）。现在外壳在 `run_app` 之前把应用图标画成 16–96 像素的 PNG，原样装进一个
  `.ico`（Vista 起 Windows 认）写在设置旁边，窗口也有了图标。放弃的：直接给 PNG（nsh 用 `LoadImageW` 按 `.ico` 读
  窗口图标，每开一个窗口记一条警告）。
  - 整件事在 frontend 的 `system::app_icon`（只在 Windows 上编译）：画图（resvg）和打包都不需要 UI 库。`.ico` 用
    `image` 的 ICO 编码器装，不自己写文件头：`image` 本来就经 nsh 在依赖树里，只多开 `ico` 这个 feature。
  - 不画 256 像素：这个文件不是 exe 的图标资源，Explorer 不会显示它，窗口和 toast 用的最大是 96。每次启动都重画
    （本机 release 约 3 ms），考虑过编译时生成或按哈希缓存，都比省下的几毫秒复杂；做 Windows 打包时 exe 要一个
    `.ico` 资源，到时一并在构建里生成。
- 注册表模块只剩开机自启在用，`write_string` 改成只写有名字的值。

## 方案

- 删掉：`shell/appkit/notifications.rs`、`system/new_mail/{macos,windows}.rs`、frontend 的 `system/notifications.rs`
  （toast、COM 类、XML）、`Parts::launching`；依赖去掉 `objc2-user-notifications`、`windows-core` 和 `windows` 只给
  toast 用的 feature。
- 新增：frontend `system::app_icon`（画图标、打包、写文件；gui 的 `system/svg.rs` 删掉）。
- 改动：`system/new_mail/mod.rs`（在根里、nsh 的发出和权限）、`linux.rs`（经 `run_on_main_thread` / `invoke` 回 GTK
  线程）、`shell/app.rs`（根里听点击、`AppOptions::icon`）、`shell/mod.rs`（`Parts::notification_pressed`），各工具包的 `notification_pressed`、
  `appkit/updater/reminders.rs`（提醒经根发出、撤掉）。
- 文档：background.md 的"系统通知"重写，gui.md、packaging.md、ROADMAP、图标的 README 跟着改。
- 验证：
  - `tests/reading.rs` 的通知测试改成从 nsh 的点击事件进来（向根发 `EventKind::Notification`），去掉根里的监听时
    它失败。
  - Windows 上新测试 `windows_loads_the_icon_at_the_sizes_it_shows`（frontend）：画出的 `.ico` 按 16/32/48/96 像素
    都能被 `LoadImageW` 读进来，写文件有单测；在 wine 里过了。
  - Windows（mingw）和 macOS（只做类型检查）交叉跑了 clippy。
  - ⚠️ macOS 的通知（显示、点击、点击启动应用、更新的提醒）、Windows 的 toast 和窗口图标还没在真机上看过。
