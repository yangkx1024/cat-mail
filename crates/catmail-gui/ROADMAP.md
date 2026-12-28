# catmail-gui roadmap

`catmail-gui` 基于 Native Shell（nsh）：Linux 上 GTK 4 和 WebKitGTK，macOS 上 AppKit 和 WKWebView，Windows 上
Win32 和 WebView2。它起初是
`nsh-spike` 分支上的试验前端 `catmail-nsh`，逐项对齐到原来基于 GPUI 的 `catmail-gui`；对齐之后 GPUI 版删掉了，
由它接替 `catmail-gui` 的名字（为什么换见 [docs/architecture/gui.md](../../docs/architecture/gui.md#选型)）。

设计以 [gui.md](../../docs/architecture/gui.md) 为准，这里记进度、还没做的事，以及 nsh 没有对应能力、要换做法的地方（标 ⚠️）。

**当前剩余未完成项**（完整上下文见下文各节）：
- P4：正文的页内查找（需注入脚本实现）
- P5：正文里直接拖入图片作为内嵌图
- P10：性能基准（内存、滚动帧率与冷启动时间）；Windows 真机验证（托盘、通知、开机启动与安装/更新/卸载）

**做法**

- **一项一提交**，在 `.agents/note/` 留记录。
- **纯逻辑放进 `catmail-frontend`，不放这里**：不依赖窗口的模型（文件夹分区、事件刷新的节流、日期格式、HTML 策略、
  设置文件、主题推导与导入……）在 frontend，单测覆盖；这个 crate 只有视图和外壳。

## P0 只读三栏

- [x] 文件夹、邮件列表（虚拟列表、滚到底取下一页）、读信区
- [x] 正文在 WebView 中渲染：CSP 断网，图片通过自定义 scheme 应答，页面 JS 禁用（Windows 靠 CSP），注入脚本回报高度和链接，并禁用页面导航
- [x] 暗色重新着色（`serve_images` 建页时同一遍里改色）
- [x] 三栏可以横向拖动（侧栏 192–384 px，读信时列表 256–640 px），宽度写回设置并在重开主窗口时恢复。⚠️ 因 nsh 的 `h_resizable` 快速拖动时会丢失结束事件导致分隔线错位，改为自己记录宽度并配合 `resize_handle`
- [x] Settings › Reading 可开「始终显示读信区」（默认关，立即生效）：右栏始终打开、列表固定两行和固定宽度，空读信区显示 "No Message Selected"，清空选择立即撤掉草稿 / 发件箱面板
- [x] 主窗口大小、位置和模式由 nsh 的 `Window::restore_bounds` 记住，关闭后重开恢复（窗口管理器不让窗口自己定位置时，比如 Wayland，位置由它决定）

## P1 应用骨架

- [x] 迁至 nsh `run_app`（#413，替代早期的平台自建循环与单窗口 `AppView`）：隐藏根常驻，用 `open_window` 打开主窗口和写信窗口；共用一个引擎，各窗口用 `shell::local` 隔离状态，退出时先保存写信窗口再关闭引擎。⚠️ 已知缺口与变通（详见 [gui.md](../../docs/architecture/gui.md#已知问题与上游)）：
      - Linux 收到 SIGTERM 时 nsh 直接关窗，写信窗口来不及保存；无会话管理器询问时注销亦然
      - Windows 通过 `WH_GETMESSAGE` hook 补齐 Ctrl+Q（nsh 仅在菜单栏 Quit 项绑定且不开放应用自定义）
      - 操作底层工具包对象时从全局句柄获取（如 GTK `gio::Application`、AppKit `NSApp`、Win32 message-only 窗口），用于 GApplication action 与 Wayland 激活等
      - 部分平台原生行为待真机验证：macOS（菜单栏、Sparkle 安装并重启、注销询问、输入框失焦、nsh 通知）、Windows（Ctrl+Q / Ctrl+W、托盘、toast 及其点击、窗口图标）与 Linux 画面表现
- [x] 会话注销前先保存写信窗口，无法关闭时阻止注销（已设 `QuitRequestOptions::system`，依赖 nsh 在 Windows/Linux 的注销支持）。⚠️ Windows、Linux 真实注销流程待实测
- [x] 引擎异步打开（`open_async`）：先显示窗口，打不开时显示原因
- [x] 单实例（`catmail_frontend::system::instance`）：再次启动时唤起已有窗口；Wayland 下用启动方的 activation token 获得焦点
- [x] 日志写进数据目录（`logging::write_file`）
- [x] 读 `settings.json`，应用外观、主题和文字大小（`set_tokens`、`set_color_scheme`、`set_font_scale`）
- [x] 图标：Heroicons SVG，`include_str!` 后用 nsh 的 `svg` 画，`currentColor` 跟随文字色（`icons.rs`）

## P2 侧栏（gui.md「侧栏」）

- [x] 跨账户的统一文件夹、有角色的文件夹、Gmail 的 Labels 一节、本机草稿、有待发时才出现的 Outbox、连接问题的说明
- [x] 侧栏一次读完（`overview`）；`DraftsChanged` 只重数该账户的草稿。引擎事件按 `Refresh::after` 决定重读什么，
      200 ms 节流，读侧栏一次一个
- [x] 右键菜单新建、重命名、删除文件夹和标签，F2 重命名。菜单是原生的 `popup_menu`，删除确认是应用的
      确认对话框（`form::confirmed`），命名用 `dialog()` 加输入框
- [x] 打开文件夹时同步它（`sync_folder`）
- [x] 账户折叠（一个账户默认展开，多个默认折叠）、子文件夹折叠
- [x] 折叠的动画：`Collapsible` 的 `reveal` 弹簧收拢高度，箭头转动
- [x] Compose（Ctrl+N）、Settings 按钮、Sync 按钮（在搜索框左边，同步时转圈，nsh 的循环动画）

## P3 邮件列表（gui.md「邮件列表」）

- [x] 按天分组。⚠️ nsh 列表的 sticky header 只能在建表时给一次，分组随数据变，所以标题是列表里的普通行，不吸顶
- [x] 时间按系统的时区和 12 / 24 小时设置（nsh 的 `locale_settings()`），列表、读信区头部、发件箱都跟着设置变；
      换了时区或过了午夜，日期标题重新分组
- [x] 两种行形：读信区关着时一行排开，打开后两行；切换时把选中的那封滚到中间。nsh 列表按行量高度，两行时主题
      按实际行数占高
- [x] 头像、未读只用字重、Gmail 用户标签；悬停的行显示 To / Cc 和操作按钮
- [x] 勾选多封（点头像或 X）、视图过滤菜单（All / Read / Unread / Flagged / Unflagged，原生 `popup_menu`）、勾选时的批量工具栏
- [x] 搜索：200 ms 防抖；先显示本地结果，1 s 后再问服务器
- [x] 搜索框获得焦点时提前登录（`connect_for_search`，见 docs/architecture/storage.md「问服务器」）
- [x] 刷新：节流、合并请求、结果没变不替换、按行的身份保持选中；选中的邮件消失时清空读信区
- [x] 草稿、发件箱两个来源；Escape 关上读信区
- [x] 行的增删动画：重读前 `animate_layout`，留下的行滑动、新来的淡入；日期标题按日期作身份
- [x] 右栏打开、关上的动画：右栏固定在打开时的位置压在列表下，列表的边滑动露出、盖回

## P4 读信与操作（gui.md「读与改」「读信」）

- [x] 工具栏、勾选工具栏、悬停的行用同一套按钮（`commands::group`）；快捷键 E、Delete / Backspace、L、
      Ctrl+Shift+M / U / L，作用于勾选的邮件，没有勾选时是选中的那封
- [x] Reply、Reply all、Forward（Ctrl+R、Ctrl+Shift+R、Ctrl+Shift+F）
- [x] 打开即已读；归档、删除、移动、去掉标签后打开下一封（`Removal`）；永久删除先确认（`form::confirmed`）
- [x] "Move to"、"Labels"对话框
- [x] 把邮件（或勾选的那些）拖到侧栏的文件夹上移动（`mailbox/drag.rs`，nsh 0.10.0 的拖放）。折叠着的文件夹不会在拖动经过时展开
- [x] 服务器拒绝的改动用通知说明。⚠️ nsh-base 只有无样式的 toast 原件，通知的样式和计时在 `toast.rs`；出错也
      改成通知，不再写在侧栏底部
- [x] 远程图片：先显示缓存里的；点击后逐批显示，换邮件即取消。不重新载入页面：页面早就请求了这些图片，
      读信区把请求留着，图片到了再应答
- [x] 打开时先显示文字、内嵌图片后到，同样是留着的请求取到一张应答一张
- [x] 图片经 nsh 自定义 URL scheme 加载（`catmail-image:`），不再向脚本注入 `data:` URL。⚠️ Linux 上因 WebKitGTK 按 8 KB 分块读取应答，用 `html::pacer` 将并发传输限制在 1 MiB 以内，防止切信卡顿（原因见 [gui.md](../../docs/architecture/gui.md#图片)）；macOS 不限流，待多图邮件实测
- [x] 附件（系统保存对话框，写文件在另一个线程）、头部（"Details"）、在浏览器打开（`hand_off`）
- [ ] 正文的查找：WebKit 没有自带的查找栏，nsh 也没给 `WebKitFindController`，要自己用注入脚本做。选中、复制、
      全选是 WebKit 自带的

## P5 写信窗口（gui.md「写信窗口」）

写信窗口和主窗口在同一个 nsh 引擎里，状态各是自己的（`shell::local`）；外壳经一个关窗请求的通道问写信窗口的视图。

- [x] 每封草稿一个窗口；一开始就是草稿，没改就关窗时删掉；停顿 800 ms 自动保存，同一草稿的引擎调用不重叠
- [x] 地址栏的解析和显示、From 下拉（原生 `popup_menu`）、附件（选文件或拖进窗口，nsh file-drop）
- [x] Ctrl+Enter 发送；关窗按钮、Ctrl+W、Escape 走同样的流程：GTK 的 `close-request` 总是拦下，交给视图决定，视图
      存好后自己销毁窗口
- [x] 退出前先关所有写信窗口，有一个关不了就不退出
- [x] 草稿的右栏：Edit、Delete draft；双击或 Enter 打开
- [x] 正文用 nsh 的 `RichEditor`：格式按钮、存 HTML 和纯文本、图片（选择、粘贴）作为内嵌附件
- [ ] 正文里拖进图片：现在拖进窗口的文件都当附件（窗口的 file-drop）
- [x] 链接：输入、粘贴的网址自动变链接（nsh 的 `link` 插件），底栏按钮和 Ctrl+K 的对话框插入、修改、去掉链接
- [x] 删掉正文里的图片后，它的内嵌附件在关窗时删掉（编辑中、发送失败后都留着，撤销还能带回来）
- [x] 回复、转发的引文在编辑器下面：收起的横栏，展开后和读信区一样显示（共用 `web/`）；去掉引文、在引文里回复

## P6 发件箱（gui.md「发件箱」）

- [x] 右栏按条目状态给出操作，可能重复的 Send again 先用 `form::confirmed` 确认
- [x] 后台发送；`unknown` 的条目从不自动重发（引擎的规则）

## P7 设置与主题（gui.md「主题与设置」）

- [x] 设置对话框：General、Appearance、Accounts、Reading、Rules、Agents、About；Ctrl+,，Ctrl + / Ctrl − / Ctrl 0 改文字大小。改了就写回
      `settings.json`，所有窗口（包括写信窗口）随之更新。下拉选择是原生的 `popup_menu`，当前项打勾
- [x] 主题：gpui-kit 主题 JSON 的颜色键映射到 shadcn 的 token，再加上应用自己的，经 `set_theme_overrides` 给每个视图；
      导入各种终端配色格式
- [x] 跟随系统外观（nsh 自带，经 XDG portal）
- [x] Rules（docs/architecture/rules.md「GUI」）：待审核的草稿、按账户的规则（编辑按钮、开关、拖动排序或上移下移、删除）、屏蔽的
      发件人；规则的对话框（新建、编辑、审核草稿，预览收件箱里的匹配，可一并应用）；读信区工具栏的"Filter messages
      like this"和"Block sender"、被屏蔽发件人的提示，搜索时筛选菜单的"Create rule from search"，新草稿的 toast 和
      设置按钮旁的计数。排序用菜单：nsh 没有可排序的列表
- [x] Agents：MCP 服务的开关、端口，令牌的增删（新令牌只在这里显示一次，可复制；加时选层级和账户）；服务由
      frontend 的 `settings::mcp::Host` 在自己的线程上运行，引擎打开后启动，退出时先于引擎停下

## P8 登录页（gui.md「登录页」）

- [x] 没有账户时自动打开；`add_account(.., Verify::Login)`；进行中不能取消
- [x] 表单字段与发件身份的表单共用；任一字段按 Enter 提交
- [x] 先选登录方式：Google、Microsoft（OAuth，在浏览器里登录、多个地址时选发件地址）或密码；侧栏的 Sign in again
      （docs/architecture/oauth.md「GUI」）。⚠️ Flatpak 里 `open_url` 能否打开浏览器还没实测

## P9 常驻与系统集成（docs/architecture/background.md）

- [x] 托盘（Open catmail、New message、Sync now、Quit）：迁至 `run_app` 后三平台统一改用 nsh `set_tray`（替代早期的 `ksni` 与平台自建托盘），单色模板图显示未读角标，随系统亮暗重绘，Flatpak 下使用唯一总线名注册；未读计数更新时同步刷新 Dock / 任务栏 / 启动器应用图标角标（`set_badge`）
- [x] 关窗后常驻，重开时恢复上次位置（`shell::left_at`）；Quit 先保存并关闭写信窗口，再停引擎，二次信号直接退出。⚠️ GTK 常驻时仍保持与显示服务器的连接
- [x] Linux 新邮件通知：⚠️ 因常驻时无视图，改用 GLib `GNotification`，点击走 `open-mail` action 打开对应 Inbox 并选中邮件（`shell/gtk.rs` 主动占用 app id 以支持 Flatpak/GNOME 唤起，详见 [background.md](../../docs/architecture/background.md#系统通知)）
- [x] 系统唤醒后立即同步：⚠️ 因常驻时无视图无法使用 `wake_count()`，改为在平台层监听唤醒信号（Linux logind `PrepareForSleep`、macOS `NSWorkspaceDidWakeNotification`）调用 `MailClient::resume()`；监听不可用时由引擎兜底（最多晚 30 秒，详见 [background.md](../../docs/architecture/background.md#系统睡眠与唤醒)）。⚠️ 真机睡眠待验证
- [x] 开机启动（macOS）：Settings › General 的“Open at login”调用 `SMAppService.mainApp`（仅 bundle 内显示），后台或登录启动带 `--background` 不开窗。⚠️ 真实登录流程待实测
- [x] 开机启动（Linux）：桌面环境写 XDG autostart 文件，Flatpak 走 Background portal（详见 [background.md](../../docs/architecture/background.md#开机启动)）。⚠️ 真实登录流程待实测；无 Background portal 的桌面会报错
- [x] macOS 常驻时切为 Accessory 激活策略：关窗后隐藏 Dock 与应用切换器图标，仅留状态栏，开窗切回 Regular。⚠️ 处于 Regular 状态且在其他应用全屏 Space 中点击状态栏不出菜单，属 AppKit 限制（见 [background.md](../../docs/architecture/background.md#两个状态)）
- [x] 退出时引擎关闭超时上限为 2 秒（`shell::app::ENGINE_CLOSING`）：超时记录日志后直接退出，避免卡住的写入阻塞退出或注销
- [x] Linux 通知正文转义（#331）：根据 GLib 实际选路决定是否转义 `&`、`<`（见 [background.md](../../docs/architecture/background.md#系统通知)），已在 Flatpak 真机实测并用 `dbus-run-session` 覆盖全部 5 条路径
- [x] 常驻内存与 WebKit 进程回收：关窗 2 秒后触发 `malloc_trim`；启用 WebView `incognito`（nsh 0.6.1）后，WebKit 渲染进程与网络进程在关窗约 50–60 ms 内退出（实测常驻主进程约 216 MB PSS，重开窗口约 242 ms；详见 [background.md](../../docs/architecture/background.md#进程模型gui-进程常驻)）
- [x] 读信区与 WebView 随主窗口复用：开窗即建渲染进程，换信不重建。⚠️ 未选邮件时置于列表下层而非隐藏，避免重绘时闪黑帧（首封内容约 2 帧出现）
- [x] 超宽邮件横向滚动条固定在读信区底部（#355）。⚠️ 因 nsh 滚动区仅支持单向滚动，由网页隐藏原生横向滚动条并回传滚动位置，读信区自绘 `web::Sideways`
- [x] 快捷键：Sync（Ctrl+Shift+N、F5）、Ctrl+F 聚焦搜索框、写信窗口的 Escape 关闭和 Ctrl+Shift+A 加附件
- [x] 对话框开着时列表的键（E、X、L、Delete、Enter、Escape、F2 等）不作用于后面的邮件。⚠️ nsh 的键不按模态框
      分范围，应用自己数开着的对话框，有就解绑（`form::keys_without_dialog`）

## P10 平台与工程

- [x] 字体：Pango 自己做回退，已确认中文各字重、粗体正常
- [x] 测试：用 nsh-testing 无头驱动窗口（读信、写信、设置、文件夹），对着假 IMAP / SMTP 服务器（`src/tests/`）。
      一个 `Headless` 跑应用的根和它开的每个窗口（`shell/headless.rs`），开写信窗口、关窗、退出、常驻都走真实的
      外壳代码。web view 里的正文、画出来的样子不在其内（docs/architecture/testing.md）
- [x] 依赖回归主 workspace 与 crates.io：nsh 0.5.0 / 0.6.0 已合入所需修复并拆出可选 feature，只启用 `webview` 与 `svg`（不再依赖 GStreamer；0.9.0 起 WebP 解码也成了可选 feature，Linux 和 Windows 另开 `webp`，写信窗口里的 WebP 图片要它），并移除了 `deny.toml` 中的 git 依赖例外
- [x] `cargo deny` 清理：许可证逐个放行；nsh-updater 升级至 zip 9 后移除 zip 8 的四个安全公告忽略
- [x] GTK 4.22 `gtk_widget_measure` 警告已随 nsh 0.5.0 修复（已在 GTK 4.22.4 确认无警告）
- [ ] 性能基准：内存、滚动帧率与冷启动时间
- [x] **Linux 打包与更新**：Flatpak（`packaging/linux/`）自建仓库发布与增量更新（不上 Flathub，详见 [packaging.md](../../docs/architecture/packaging.md)），应用内经 Flatpak portal `UpdateMonitor` 检查并提示更新（见 [background.md](../../docs/architecture/background.md#更新flatpak)）
- [x] macOS 后端（AppKit + WKWebView，`shell/appkit.rs`）：与 GTK 共用窗口状态、退出、常驻、设置与主题。⚠️ AppKit 无原生异步执行器，用 `async-task` 在主 dispatch queue 调度 future；菜单栏提供应用菜单（⌘Q）、Edit 与 Window（⌘W），点击 Dock 图标唤回主窗口
- [x] macOS 状态栏图标与 Dock 未读角标：共用计数逻辑，迁至 nsh 托盘与 `set_badge`
- [x] macOS 窗口外框（`chrome.rs`）：主窗口一体式标题栏（红绿灯对齐 52 pt 工具栏并居中），写信窗口保留自绘标题栏
- [x] macOS 磁盘映像打包（`packaging/macos/build-dmg.sh`）：bundle 内菜单栏与 Dock 图标正常（`cargo run` 启动无 bundle，仍显示可执行文件名）
- [x] macOS 新邮件与更新通知：迁至 nsh `run_app` 统一通知（仅 bundle 内可用，含 Sparkle 更新提醒）。⚠️ 迁移后待 Mac 真机实测
- [x] macOS 注销确认：通过 `QuitRequestOptions::system` 接入 `on_quit_request`，待写信窗口保存并关闭引擎后退出，无法关闭时取消注销。⚠️ 真实注销待实测
- [x] **Windows 外壳**（`shell/win32.rs`：Win32 + WebView2）：已迁至 nsh `run_app`（#413），仅保留 UI 线程 message-only 窗口与补齐 Ctrl+Q 的 `WH_GETMESSAGE` hook
- [x] **Windows 托盘与通知**：已随 `run_app` 统一改用 nsh 托盘与通知（#413），启动时生成 `.ico` 用于窗口与 toast 图标。⚠️ 真机表现待测
- [x] **Windows 开机启动**：`catmail-frontend` 的 `system::autostart` 写入 `HKCU\…\Run`（带 `--background`）
- [x] Windows 正文渲染（WebView2）：开启 JS 并靠 CSP 拦截页面脚本（否则 Chromium 禁用 JS 会导致注入脚本无法回报高度），同时关闭 Chromium 遮挡判断以免虚拟机不出帧
- [x] Windows 正文图片：启用 nsh `url_scheme` 注册 `catmail-image://app/<页号>/…`。⚠️ 真机实测待验证（内嵌、远程与切信取消）
- [ ] 在真机上确认 Windows 的托盘（点击置前、Explorer 重启、缩放、退出清理与 16 px 角标）、toast（显示、点击与冷启动）及开机启动
- [x] Windows 打包（#422）：使用 Velopack 打出 x64 / arm64 的 `Setup.exe` 与自签名更新源（`packaging/windows/`），`build.rs` 内嵌版本与图标资源。⚠️ 真机安装待测
- [x] Windows 应用内更新（#422）：由 `catmail-frontend` 实现自签名更新源检查、提示与重启（见 [background.md](../../docs/architecture/background.md#更新windows)）。⚠️ 因卸载钩子在 `run_app` 之前执行，卸载时需对照 nsh 路径自行清理 toast 注册表（读取 `CustomActivator`）与 WebView2 缓存目录（若 nsh 改名则会残留）。⚠️ 真机安装、更新与卸载待测
