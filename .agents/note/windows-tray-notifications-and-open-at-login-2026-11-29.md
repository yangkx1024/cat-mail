# Windows 的托盘、新邮件通知与开机启动

- 日期：2026-11-29
- 类型：功能

## 背景

Windows 的图形界面已经接上 nsh 的 Windows 后端，能常驻、单实例唤起、听系统唤醒，但托盘（#109）、新邮件通知和开机启动
都只有占位：关掉窗口后应用在后台跑着，却看不见、不提醒，也不能登录时启动（#106 余下的 Windows 部分）。

## 决策

- **不用 nsh 的托盘、toast 和登录项**：nsh 0.7.2 的 Windows 后端三样都有，但托盘挂在视图的窗口上、toast 经视图的根，
  常驻时都没有视图；登录项只给 `run_app` 的独立应用，命令也不能带 `--background`。与 macOS 一样由应用自己做，放在
  `catmail-frontend`（Win32、WinRT、COM，不属于哪个 UI 库），实现参考了 nsh 的做法。
- **托盘图标挂在自己的隐藏顶层窗口上**，不借外壳的隐藏窗口：托盘项在 frontend，外壳不该知道它的消息；只收消息的窗口
  收不到 `TaskbarCreated` 和 `WM_SETTINGCHANGE`。sent 的消息可能在调用 `Shell_NotifyIconW` 途中进来，转成自己队列里的
  消息再处理，不重入状态。
- **图标同 Linux**：带角标的应用图标，按任务栏（不是应用）的亮暗选亮色或暗色版，画成 16 到 48 像素几种，按当前小图标
  尺寸挑。没有用 nsh 那种单色模板图：和 Linux 一致，角标也看得清。
- **进程结束前拿掉托盘图标**：否则图标留到鼠标划过才消失。外壳的 `Parts` 加了 `stopped`，`finish` 一开始调用；没有让
  外壳直接调托盘，保持外壳不认识 `system`。
- **toast 的登记用注册表，不要快捷方式**：`AppUserModelId` 下的名字、图标、`CustomActivator`，加上 COM 类的
  `LocalServer32`，每次启动重写。点击由自己注册的 COM 类在主线程上收；应用退出后点击会带 `-ToastActivated` 启动应用，
  这样的启动照常开主窗口再转过去，没有为它另加"不开窗口"的分支。
- **不设进程的 AppUserModelID**：没有带同一 id 的快捷方式时，固定到任务栏的图标会和运行中的窗口分开。toast 用
  `CreateToastNotifierWithId` 指定 id，不依赖它。
- **toast 的图标**：`IconUri` 只能是文件，把亮色应用图标画成 96 像素 PNG 写在设置文件旁边，内容没变不重写。
- **开机启动是 `Run` 值**：值就是设置，同 Linux 的 autostart 文件。用户在设置或任务管理器里关掉的（`StartupApproved`
  里第一个字节为奇数）读作 `NeedsApproval`，打开开关时打开设置的启动应用页，不替用户改回去，同 macOS。

## 方案

- `catmail-frontend`：`system/tray/windows.rs`（通知区域图标、菜单、跟任务栏亮暗、`Bitmap`）；`system/notifications.rs`
  （toast、注册表登记、COM 类、图标文件）；`system/autostart/windows.rs`（`Run` / `StartupApproved`）；三者共用的
  `system/registry.rs`（当前用户注册表的读写，测试用的临时键）；`tray::NOTIFICATION_AREA_SIZES`，由 `tray::icon` 选。
- `catmail-gui`：`system/tray/windows.rs`、`system/new_mail/windows.rs` 换掉占位；把 SVG 画成像素的部分从 `tray` 挪到
  `system/svg.rs`（托盘和 toast 图标共用）；`tray::stop` 与各平台 `Item::remove`；`shell::Parts::stopped`、
  `shell::config_dir`；`main.rs` 在 Windows 上也在 `launching` 里装好通知。
- 依赖：workspace 的 `windows` 加 `Data_Xml_Dom`、`UI_Notifications`、`Win32_System_Com`、`Win32_System_Registry`、
  `Win32_UI_Notifications`，新增 `windows-core`（`#[implement]` 展开要它），都是 nsh 已经在用的版本和特性。
- 验证：新增单测（像素顺序、挑尺寸、建图标、菜单文字；注册表的读写；toast 的 XML 转义、类的键、点击交回 tag；`Run` 值的开关、
  `StartupApproved` 的读法、过长的路径；GUI 里各尺寸带角标的图标），在 mingw 交叉编译 + wine 下通过，注册表的测试用
  自己的键。Linux 的 clippy 与测试通过。⚠️ 托盘、toast、开机启动还没在真机上确认（wine 没有可用的通知区域和
  WinRT 通知），记在 `crates/catmail-gui/ROADMAP.md`。
