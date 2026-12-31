# GUI

[← 架构](../architecture.md)

`catmail-gui`，基于 longbridge 的 [Native Shell](https://github.com/longbridge/nsh)（nsh）：界面是各平台自己的
控件，Linux 上 GTK 4 加 Pango，macOS 上 AppKit，Windows 上 Win32 加 Direct2D、DirectWrite；布局用 Taffy，状态是
SolidJS 式的 signal。邮件正文放在 nsh 的 web view 里（WebKitGTK 6.0、WKWebView、WebView2）。

与 UI 库无关的模型都在 `catmail-frontend`（侧栏、列表、命令、写信、发件箱、登录表单、主题、设置、托盘、通知
的措辞……），这个 crate 只有视图和外壳。nsh 用 crates.io 上的版本（根 `Cargo.toml`）。逐项的进度、未做的事和 nsh 的变通（⚠️）见 [`crates/catmail-gui/ROADMAP.md`](../../crates/catmail-gui/ROADMAP.md)。

## 选型

起初 GUI 基于 GPUI 和 gpui-kit，正文由 Blitz（`catmail-render`）在进程里排版、画成像素。之后用 nsh 写了一个
试验前端，逐项对齐到同样的功能，2026-11 起它取代了 GPUI 版，GPUI 版连同 `catmail-render` 删掉了：

- **开发体验更好**：原生控件、signal 和 Taffy 布局；文字、输入法、选择、复制、菜单、对话框、文件选择都是
  系统的，不用自己做。GPUI 版为字体（Linux 上可变字体的字重、CJK 回退）、文字选择、菜单焦点做过大量变通。
- **没有卡住我们的问题**：nsh 缺的（通知、查找栏、部分 AppKit 集成）都能在应用里补上，见 ROADMAP 的 ⚠️。
- **正文用浏览器内核，兼容问题少**：邮件 HTML 是给浏览器写的，Blitz 还在 beta，表格布局、旧式颜色属性都要
  在 fork 里修。代价是 WebKit 自带网络，断网改由页面自己做（见[读信](#读信)），以及每个窗口一个 WebKit 渲染
  进程的内存。
- GPUI 版评估过嵌入 WebView 并放弃：WebKitGTK 不能嵌进别人的 Wayland surface，整个应用要跑在 XWayland 上。
  nsh 的 Linux 后端本身就是 GTK，web view 是普通的 GTK 控件，这个问题不存在。

模型早已抽进 `catmail-frontend`，换 UI 库时没有动它们：GPUI 版和 nsh 版共用过同一份。

## 结构

按窗口和区域分目录，仿照原来 GPUI 版的划分：主窗口的各栏在 `mailbox/`（读信区也是它的一栏），主窗口打开的
写信窗口、设置对话框和登录页在 `windows/`，窗口之外跟着引擎的部分在 `system/`，大的视图再把"状态和行为"与
"长什么样"（`view.rs`）分开；各处共用的小部件和状态放在 `src/` 下。

分层从上到下：`main.rs` 把应用拼起来；主窗口（`mailbox/`）用写信窗口、设置对话框和登录页（`windows/`）；它们
都跑在外壳（`shell/`）上，用 `src/` 下共用的部分。下层不引用上层：外壳不知道窗口里是什么，主窗口的视图、窗口外
跟着引擎的部分（`system/`：托盘、通知、唤醒）由 `main.rs` 交给它（`shell::Parts`），写信窗口的视图由开它的主窗口
给（`shell::opened`）；账户的状态在 `accounts.rs`，侧栏、列表、设置、登录页都读它，不经过侧栏。主窗口里也一样：
各栏（`panes.rs`、`sidebar.rs`、`list/`、`reader/`、`draft.rs`、`outbox.rs`）在上，命令、写信的发起、"Move to"与
"Labels"在中间，列表显示什么、选中和勾选了什么（`listing.rs`）在下，各栏都读它、经它改邮件。

`src/` 下的共用部分（按钮、表单、图标、动效、通知）各自被许多视图用，没有按目录归拢：放在一起的模块只多出一层
路径，藏不住什么。外壳带着每个窗口和视图都要的三样：视图的工作在哪里跑（`tasks.rs`）、主题怎样交给 nsh
（`theme.rs`）、窗口顶部（`chrome.rs`）。

```
src/
  main.rs          启动：交给已在运行的实例或成为它（catmail_frontend::system::instance），日志，引擎的选项；把主窗口的视图
                   和窗口外的部分（托盘、通知、唤醒）交给 shell::run
  engine.rs        引擎：属于应用，不属于窗口；打开中、已打开、失败、已关闭
  accounts.rs      主窗口读到的账户（文件夹、发件身份、状态）和 Sync：侧栏、列表、命令、设置、登录页共用
  shell/           外壳：mod.rs 设置与主题、托盘和通知的请求、MCP 服务；app.rs run_app 的根：窗口、常驻与退出；
                   locals.rs 窗口自己的状态（`Window` 句柄）；gtk.rs、appkit.rs、win32.rs 工具包的主线程，headless.rs 测试里的
    tasks.rs       另起线程的工作
    theme.rs       主题映射到 nsh（shadcn）的 token
    i18n.rs        语言桥接：跟随 nsh 的 locale_settings()、应用语言设置、非响应式代码读取当前语言
    chrome.rs      窗口顶部：macOS 的一体式主窗口、写信窗口的标题栏、各栏顶部的工具栏
  mailbox/         主窗口
    mod.rs         引擎打开前留空、失败的原因、登录页或三栏、引擎事件的刷新
    panes.rs       三栏和拖宽度的把手，右栏按选中的是邮件、草稿还是发件箱条目（始终显示时清空选择立即撤掉草稿 / 发件箱面板）；右栏共用的关闭按钮、字段行
    sidebar.rs     侧栏：统一文件夹、账户与文件夹、标签、连接说明
    folder_commands.rs  文件夹的右键菜单：新建、改名、删除、Empty Trash / Erase Junk mail
    listing.rs     列表显示什么：发起读取并交给 frontend 的 ListModel、选中、勾选、视图过滤、搜索、侧栏选中的地方；
                   对邮件的改动（run_change），之后选中跟着移
    opened.rs      读信区打开的是哪封（选中的那封，或从读信区打开的同会话的另一封）、它的会话；
                   工具栏、快捷键、回复转发问的都是它
    list/          中栏：mod.rs 列、标题、搜索框、快捷键、开合右栏时行留在原处（设置可改为始终显示）；rows.rs 日期标题和三种行
    commands.rs    对邮件的命令：图标按钮组、快捷键、被拒改动的通知
    compose.rs     从主窗口发起新邮件、回复、转发与对应快捷键
    picker.rs      "Move to"与"Labels"对话框，以及选了之后的移动、加去标签
    drag.rs        把列表里的邮件拖到侧栏的文件夹上：拖动源、放置目标、跟着指针的预览
    draft.rs outbox.rs  草稿、发件箱条目的右栏
    reader/        读信区（邮件的右栏）：mod.rs 打开、远程与内嵌图片、附件的保存；view.rs 工具栏、头部、正文的
                   web view、附件
  windows/         主窗口打开的窗口、对话框，和没有账户时代替它的登录页
    composer/      写信窗口：mod.rs 状态、保存发送关闭、附件、发件人、格式与图片；rich.rs 正文的编辑器；
                   quote.rs 引文；view.rs 窗口
    settings/      设置对话框：mod.rs 设置的跟随、对话框和 General；appearance.rs、accounts.rs、reading.rs、rules.rs、templates.rs、agents.rs、about.rs 各一节
    login.rs       登录页（先选 Google、Microsoft 或密码）、发件身份的表单、重新登录的对话框，重新输入密码的入口
  system/          窗口之外、跟着引擎的部分，有没有窗口都在
    tray/          托盘：mod.rs 在应用的根里计数、设 nsh 的托盘（何时数、图标和文字由 frontend 定），linux.rs 跟着
                   portal 的亮暗
    new_mail/      新邮件的系统通知，在应用的根里：mod.rs 攒与重读、macOS 和 Windows 用 nsh 的通知；linux.rs GNotification
    wake.rs        系统唤醒：告诉引擎重新连接并立即同步（logind、NSWorkspace）
  web/             mod.rs 邮件 HTML 的 web view 与图片应答（读信区和写信引文共用）；sideways.rs 自定义横向滚动条
                   （页面：CSP、注入脚本和消息协议在 catmail_frontend::html）
  form.rs          对话框外框、字段、提交（含忙碌转圈）、确认对话框、只要一个名字的对话框
  buttons.rs       图标按钮（工具栏、行两种尺寸）、主按钮、文字按钮、分隔、提示、折叠按钮与转圈、侧栏式菜单的项
                   （主窗口的侧栏和设置对话框的分节）
  motion.rs        动画参数、布局动画、减弱动态效果检查
  clock.rs         系统的时区和 12 / 24 小时设置，日期分组用的今天
  toast.rs         窗口里的通知；report 记日志并提示出错
  icons.rs         Heroicons
  tests/           nsh-testing 无头窗口测试：mod.rs（Desktop 夹具）、reading.rs、writing.rs、settings.rs、folders.rs、
                   backup.rs（设置里备份、带密码的备份输两遍口令、带邮件的备份及其取消、登录页恢复并重启、恢复带邮件的备份、加密的备份问口令、库打不开时恢复、设置写不回去时的对话框）
```

## 外壳

应用跑在 nsh 的 `run_app` 上（`shell/`，window model v2，longbridge/nsh#2307）：`run_app` 的根（`shell/app.rs`）是一个
不显示、一直活着的应用宿主，主窗口和写信窗口都由它用 `open_window` 打开，同一个 nsh 引擎渲染所有窗口。到 2026-11
为止外壳是自己跑工具包的应用（`gtk::Application`、`NSApplication`、自己的 Win32 消息循环），每个窗口嵌一个 `AppView`：
那时的 `run_app` 一个视图一个窗口、关窗就结束。评估与迁移见 #413。

- **两个线程**：nsh 的引擎线程跑应用根和所有窗口（开关窗口、退出流程、常驻、应用设置与主题、接收后续启动实例发来的激活请求）；工具包主线程（平台的 UI 线程，`run_app` 在上面跑事件循环）负责窗口之外、必须依赖平台 API 的部分（系统唤醒、Flatpak 更新、MCP 服务线程管理、Linux 的 `GNotification`）。托盘与新邮件通知挂在应用根里（`Parts::engine_opened_in_app`），通知点击也在根里接收（`next_notification_press`）。
  - 主线程通过 `shell::in_app`（一个队列，根启动后由后台任务消费，启动前入队的会先排着）请求应用根做事（`show_at`、信号、Linux 托盘亮暗变化）；应用通过 `toolkit::invoke` 或 nsh 的 `run_on_main_thread` 把任务派回主线程。两者并存是有意的：nsh 的 `run_on_main_thread` 只能在引擎线程上调用且要等本轮提交后才运行，且在无头测试（无平台主线程）时会落回引擎线程；`shell::on_main` 走工具包队列，任何线程都能调，在测试中落到测试主线程，要在主线程上 `shell::spawn` 的逻辑（`engine_opened`、MCP 服务）只能走它。
- **nsh 响应式模型（`owner` / `signal` / `effect`）**：nsh 采用类似 SolidJS 的细粒度响应式模型——`signal` 是可订阅的状态单元；`effect` 会在内部读取的 `signal` 变化时自动重新执行；而每个 `signal`、`effect` 和异步任务都归属一个 `owner`（所有权作用域，如某次列表渲染或按钮子树），当 `owner` 销毁（例如组件从视图移除）时，其名下的状态、监听和任务会自动清理与取消。
- **窗口自己的状态**：由于所有窗口共用同一个 nsh 引擎，nsh 的 `global` 在整个应用内全局共享。因此窗口隔离的状态放在 `shell::Window` 里：外壳构建窗口内容时创建一个 `Window` 句柄，每种类型对应一个 `signal`（`w.local::<T>()`），随窗口内容销毁。不拿来显示的值（元素的 ref、缓存）不放进 signal，用 `w.kept::<T>()`（每种类型一个 `stored`）：视图在构建时就要写它，而构建是在一次 effect 里，往 signal 里写会让响应图在一轮运行中途再跑一遍，nsh 的调试构建对此告警。跟着另一个值变的状态用 `computed` 或 `linked_signal`（规则对话框的“一并应用”、读信区头部的展开）；effect 里只读它依赖的值，随后对这次变化做的一步（读信区载入页面、列表的开合过渡、对话框登记自己）放在 `untracked` 里。写信窗口之间、写信窗口与主窗口之间的表单字段、通知和弹窗计数互不串扰；主窗口关了再开也从头初始化，与早先“一窗一引擎”时相同。
  - `Window` 是 `Copy` 句柄，作为参数一路传给需要读写窗口状态的函数，事件处理函数与异步任务直接捕获它，而不在回调里查 context。这是因为事件处理函数运行在“它被创建时的 `owner`”下：如果一次点击移除了按钮自身（例如取消最后一个勾选使标题栏按钮消失），该 `owner` 会被当场销毁，随后的 `use_context` 就会找不到任何上下文。这是 nsh 的硬性规则，`clippy.toml` 已全局禁用 `use_context` / `provide_context`。
  - 处理函数里需要比触发元素活得更久的异步任务，必须用 `w.spawn`（挂在窗口内容的 `owner` 上）或更窄的 `shell::Scope`（用于登录页、重新登录对话框：离开页面或关窗即停），绝不能直接调 `spawn`（后者归属元素自身的 `owner`，点击移除元素时会当场把任务取消）。
- **引擎**由应用持有（`engine.rs`）：根在引擎线程上 `open_async`，视图通过 `engine::opened` 等待它；打不开时窗口显示原因，若属于数据库损坏或版本过新等可恢复情况则给出 Restore from a backup（`engine::Failure::restorable`，见[备份与恢复 / 前端](backup.md#前端)）。门面返回的 future 在 nsh 任务里 await，实际工作仍在引擎自己的 tokio runtime 上跑。
- **退出**：外壳设置 `QuitMode::Explicit`，最后一个窗口关闭后由应用决定进入常驻还是退出。用户发起或系统询问的退出请求（`QuitRequestOptions::system`）统一经 `on_quit_request` 交给 `shell/app.rs` 的 `quit`：先依次关闭写信窗口并保存草稿（任意一扇关不了则取消退出），再停 MCP 服务与引擎并调用 nsh 的 `quit()`；若平台不经询问直接强行结束，则在 `on_app_quit` 里同步兜底关闭引擎（`finish`，⚠️ 此时写信窗口来不及保存）。完整退出状态机与各平台信号处理见[后台运行 / 退出](background.md#退出)。
- **快捷键**：Linux 的 Ctrl+Q、Ctrl+W 由 nsh 处理；macOS 的 ⌘Q、⌘W 放在菜单栏里（`appkit::menu_bar`，设置 `set_application_menu`；应用菜单在 About 下还带 Settings…（⌘,）和打包版的“Check for Updates…”，Settings 通过 `shell::show_settings` 排队给主窗口打开）。Windows 上 nsh 仅在显示菜单栏时才用应用菜单的 Quit 接管 Ctrl+Q，且不提供自定义绑定；⚠️ 外壳在 UI 线程挂载 `WH_GETMESSAGE` hook 在消息分发前拦截 Ctrl+Q，Ctrl+W 则走 `on_key`。
- **写信窗口** `close_on_press: false`：点击关闭按钮或按 Ctrl+W 时先交由视图确认保存，完成后再请外壳销毁窗口（`shell::composer_closed`，在应用根的下一轮循环才执行，确保视图收尾任务跑完）。最小尺寸由 nsh 的 `min_size` 限制。
- **工具包胶水层**（`gtk.rs`、`appkit.rs`、`win32.rs`）只补齐 nsh 尚未提供的平台能力（具体机制见[后台运行](background.md)）：
  - Linux：从 `gio::Application::default()` 获取 nsh 创建的 GTK 对象（⚠️），用于抢占会话总线 app id（通知点击）、监听 SIGHUP / SIGINT，以及将后续启动传来的激活令牌设给主窗口（`set_startup_id`；托盘激活令牌由 nsh 自行处理）。
  - macOS：在 `run_app` 前启动 Sparkle 更新器、安装 Ctrl+C 处理器、监听 `NSApplicationDidFinishLaunchingNotification`（识别登录项启动），并在常驻 / 显示窗口间切换 Accessory / Regular 激活策略；主线程 future 通过 `async-task` 跑在主 dispatch queue 上。
  - Windows：在 UI 线程创建 message-only 窗口承接跨线程 `invoke`（窗口就绪前的任务先排队），在 debug 控制台接管 Ctrl+C（release 为 GUI 子系统，无控制台），并在 `run_app` 前把 `.ico` 图标（`catmail_frontend::system::app_icon`）传给 `AppOptions::icon`（打包版 exe 还通过 `build.rs` 内嵌图标组，见[打包](packaging.md#构建build-windowssh)）。
- **输入框失焦**：在输入框外按下时焦点离开输入框，像浏览器那样，作用于邮件的单键（E、X、L）才到得了视图。
  nsh 0.8.0 起三个平台都这样（longbridge/nsh#3846），之前 Linux 和 macOS 由外壳各用一个事件 monitor 补上（#248）。
- **对话框开着时停掉列表的键**：nsh 的窗口键表先于对话框拿到按键，对话框打开时也不把焦点留在里面，所以
  列表的键（E、X、L、Delete / Backspace、Enter、Ctrl+Shift+M / U / L、F2）会作用于对话框后面的邮件，Escape
  也被「关上读信区」拿走、到不了对话框的取消。应用的对话框都用同一个外框（`form::modal`，
  picker 用 `form::dialog_frame`），打开时登记到窗口的对话框栈，这些键只在栈空时绑定（`form::keys_without_dialog`，
  主窗口和写信窗口都是），对话框一开就解绑，Escape 交给对话框。
- **通知跟着最上层的对话框**：nsh 的 overlay 只盖在它所在的根视图（窗口或包着它的 dialog）之上，挂在窗口根上的
  通知会被任何对话框盖住（设置里的报错、备份完成的提示都看不见）。所以外框里都带一份通知，只有栈顶的那个
  显示；没有对话框时显示窗口根上的那份（`form::window_layers`）。有通知时才建通知栈；悬停（暂停计时）记在窗口
  里，计时任务读它。每建一份通知栈都把它清成没悬停：悬停时搬走的那份收不到指针离开，不清的话通知再也不消失。
  通知上的按钮在对话框里也能按，所以它打开的东西不能顶掉正在编辑的内容：规则草稿的 Review 在编辑器开着别的规则
  时等它关上再打开（`rules::review`）。
- **确认和提示是应用自己的对话框**（`form::confirmed`、`form::told`），不用 nsh 的 `alert_dialog`：后者是系统原生的
  alert，Linux 上会被设置之类的 nsh 对话框盖住（它们各在自己的原生窗口层），样式也和应用不一致。`confirmed`
  （Cancel 和用危险色填充的动作，上面的字按对比度取主题的背景色或前景色）、`told`（只有一个按钮）都要传窗口，返回可以 await 的回答；窗口关掉时回答是取消。一次
  一个：开着时再问，前一个按取消回答。无障碍角色是 alert dialog，名字是标题；打开时焦点在 Cancel（提示框在唯一
  的按钮上），Enter / Space 按下它，Escape 取消。它们和原生 alert 一样要先回答：开着时主窗口自己的快捷键（写信、
  回复、设置、同步、搜索）都停掉（`form::keys_unless_asked`），不然按 Ctrl+, 设置会盖在问题上。说明太长（备份里的
  账户、出错原文）时在窗口里滚动，按钮一直在下面。危险色上的字两种主题色都不到 4.5:1 时（Nord 的中间调红）
  用黑或白。
- 单行的名字对话框（`form::name_dialog`）、备份的选项和进度对话框在窗口根上各挂一次（`mailbox::window`），
  最后是 `form::window_layers`（确认对话框、通知；写信窗口的根上也有），盖在打开中、邮箱、库打不开三种页面之上：哪一页发问都有地方
  显示，新加一个带 Restore 的页面不用自己挂。别的对话框（设置、规则等）挂在 `mailbox()` 里。nsh 按出现的先后叠，
  不按树里的位置，从设置里发起的确认、进度后出现，所以显示在设置上面；同一轮里一起出现时设置反而在上，所以
  不要在打开设置的同一轮里发问。这几个对话框（名字、备份选项、确认）都是"问一次、答一次"：
  请求类型实现 `form::Request`（说明回答的类型），`form::ask` 打开并返回可以 await 的回答，`form::answer` 关掉它，
  `form::asked` 把它挂在窗口根上。同一类型一次一个，开着时再问，前一个按放弃回答（`None`）；点取消、窗口关掉
  也是 `None`。名字对话框请求失败时留着重试，成功才回答。
- **单实例**：nsh 建的 GTK 应用是 `NON_UNIQUE`（不设 `single_instance`、URL scheme），不经 D-Bus 判断唯一；一个
  数据目录一个应用由引擎的锁和 `gui.sock` 决定（见[后台运行](background.md#单实例与唤起)），这在 `run_app` 之前。
- **app id** 是 `net.yangkx.catmail`（`catmail_core::APP_ID`，frontend 和 `shell` 重新导出）：Wayland 的
  app id、X11 的 `WM_CLASS`、`.desktop` 文件名、macOS 的 bundle id。

### 窗口外框（macOS）

`shell/chrome.rs`。macOS 上主窗口没有系统标题栏：它只写着窗口名，占一行又不提供什么。Linux 上仍用系统的标题栏。

- **主窗口是一体式**（像 Mail.app，nsh 的 `TitleBarStyle::Hidden`，经 `current_window().set`）：内容一直到窗口
  顶部，红绿灯在侧栏左上角。顶部一行就是红绿灯所在的行（向 nsh 要 52 pt，AppKit unified 工具栏给按钮的那一行高，
  `title_bar().top` 报的就是它）。红绿灯由应用摆（nsh 的 `controls_offset`）：在这一行里居中，左边距 12 pt，和侧栏
  内容（Compose）对齐；AppKit 给没有工具栏的窗口的位置更靠边。右栏的工具栏和中栏的同步、搜索一行都是
  这个高度、互相对齐，侧栏顶部空出这一行。这一行按下拖动窗口（`window_drag`）。全屏时红绿灯隐藏，这一行回到
  平常的 48 pt。打不开引擎的页顶部空出这一行（`chrome::page`）；登录页的这一行放它的返回图标（`chrome::page_bar`，
  在红绿灯后面）。
- **写信窗口保留标题栏**，但是应用自己画的：侧栏的颜色，标题（信的 Subject）居中。系统的标题栏配不上导入
  主题的颜色。设置是主窗口里的对话框，没有自己的窗口。
- 窗口标题仍然设置（窗口菜单、Mission Control、辅助功能读它），只是不显示。

## 状态与事件

状态是窗口自己的（`shell::Window`：每种类型一个 signal，每个窗口一份，见[外壳](#外壳)）。窗口里起的任务都属于
这个窗口（`Window::spawn`，用窗口内容的 owner）：一行的点击开始的工作比这一行活得久，随窗口一起结束。列表的
行把要读的窗口状态在列表里取一次（`list::rows::Rows`），指针所在的行是列表自己的 signal，不是窗口的。选中文件夹或邮件经
`effect` 起任务，选中变了，effect 重新运行，还在加载的旧任务随之取消。

客户端开着后台同步、后台发信、预取正文和 GC。GUI 自己不同步账户：Sync 按钮（Ctrl+Shift+N、F5）和托盘的
"Sync now"调 `MailClient::sync_now`，由后台同步来做（见[同步 / 后台同步](sync.md#后台同步与-idle)）；有账户
`syncing` 时搜索框旁的 Sync 按钮换成 macOS 式的菊花转（`assets/spinner.svg`：12 根辐条依次变淡，`Easing::Steps`
按一根辐条 30° 跳着转，一秒一圈，不变暗），停了换回图标；失败时侧栏底部显示连接问题。后台同步在两次完整
同步之间只盯 INBOX，所以打开一个文件夹时同步它（`sync_folder`，见[同步 / 打开的文件夹](sync.md#打开的文件夹)），
失败只记日志。

哪个事件重读什么由 `catmail_frontend::mailbox::refresh::Refresh::after` 一张表决定：

- **侧栏**一次读完：`MailClient::overview` 在一个读事务里取所有账户的文件夹（含计数）、草稿数和发件箱。
  连接状态不在数据库里，结果落到窗口时才取 `account_status`，不会比它的事件旧。账户增删、`FoldersChanged`、
  `MessagesChanged`（计数）、`OutboxChanged` 重读侧栏。
- **草稿数**：本机草稿加服务器上其他客户端写的草稿（见[侧栏](#侧栏)）。写信窗口每次停顿都保存，
  `DraftsChanged` 只重数该账户的草稿（`count_drafts`）。它和侧栏的读取没有先后，所以按账户记下收到的次数
  （`DraftCounts`），开始得比最近一次事件早的读取不改这个账户的草稿数。反过来，侧栏开始读取时，还没返回的单独
  计数作废：服务器草稿变化只触发 `MessagesChanged`，先开始的计数可能不含它。
- **列表**：`MessagesChanged` 且列表显示这个文件夹（统一文件夹是匹配的文件夹之一，Drafts 是账户的服务器
  Drafts 文件夹），或显示搜索结果或统一的 Flagged（任何文件夹变了都可能影响结果）；账户增删、`FoldersChanged` 也重读搜索结果、
  统一文件夹和所有账户的草稿、发件箱（所属文件夹、账户可能变了）；侧栏读完后列表显示的文件夹变了也重读（账户第一次
  同步时邮件的事件可能早于侧栏读到这个 INBOX）；`DraftsChanged` / `OutboxChanged` 且显示该账户的草稿 / 发件箱。
  重读已显示的行，按行的身份保持选中；选中的邮件不见了（被删除、UIDVALIDITY 改变）时清空读信区，用户自己移走的
  除外（见[读与改](#读与改)）。
- `AccountStatusChanged` 直接更新连接说明；`ChangesRefused` 报告被拒绝的改动；`PendingOpsChanged` 什么也不触发。
  `Lagged` 时整体刷新（侧栏、列表，并查一次被拒绝的改动）。
- **节流**（`Throttle`）：一次读取之后 200 ms 内的事件攒着，间隔结束时合在一起读一次。单个改动（标记已读）
  马上显示，一次同步的几十个事件每 200 ms 最多读一轮。节流之下，读侧栏和列表各自还合并请求（`Coalesce`）：
  同一时间最多一次读取，期间再有事件只记下，完成后补读一次；已交给引擎的读取不会因为换了任务而不做。
- 读回来的和正显示的一样时不替换：同步每批邮件发一个事件，多数轮次什么都没变。
- **分页**：文件夹和搜索结果每页 200 条，滚到底再取下一页，按游标取排在最后一行之后的（见
  [存储](storage.md#列表顺序与分页)）：顶上新来或删掉的行不会让下一页重复或漏行。

## 侧栏

侧栏模型全部在 `catmail-frontend` 中实现并配有表驱动测试：`folders` 负责文件夹层级树，`mailbox` 定义侧栏位置（`Place`，含名称、图标和所列文件夹），`mailbox::sidebar` 负责分组排序、折叠状态（`sidebar_groups`、`Folds`）以及账户刷新后的响应决策（`SidebarModel`，包括串行读取、保留更新的草稿数、消化窗口打开前由托盘或通知传入的跳转/写信请求、原位置消失时回到起始处，以及所列文件夹变化时触发列表重读）。

`mailbox/sidebar.rs` 只负责把模型结果写入 nsh 的 signal 并渲染出来。各账户的分组子树通过 `Rc` 共享：每当账户变化时只构建一次，向各视图层传递时无需整棵复制。

有多个账户时最上面一组是**统一文件夹**（只有一个账户时不列），标题是 Unified Folders，和下面账户分组的标题 Accounts 一样的样式；账户分组在它下面，默认折叠。统一的一组依次是：

- **角色文件夹**：和账户里的顺序一样（见下），每行是所有账户的对应文件夹（`Place::Unified`），Inbox、Drafts 和
  Flagged 总在，其余没有账户有时不列。All Mail 和 Important 不列，只在各自的账户里：基本只有 Gmail 有这两个，
  而且 All Mail 里的邮件在别的行里都找得到（收件箱、已发送、草稿各在各的行，其余的在 Archive），列出来只是把
  Gmail 的邮件再列一遍。它们下面的文件夹（如果有）按没有角色的文件夹算。Drafts（`Place::Drafts(None)`）和账户里的 Drafts 一样，合并本机草稿和其他客户端写的草稿，
  只是列所有账户的；Outbox（`Place::Outbox(None)`）有待发的邮件时才出现。子文件夹挂在角色文件夹下面，
  默认收起。
- **Folders** 和 **Labels**：没有角色的文件夹、Gmail 用户标签各收在一行下面，按层级嵌套，默认收起。这两行本身不能
  选中，点一下就展开或收起；跳到其中某一项时（`Folds::reveal`）展开它所在的行。这两行下面的每一行（以及角色
  文件夹下的子文件夹）指针停留时提示它来自哪些账户，一行一个地址（`Item::listed_by`）：角色文件夹各账户都有，
  这些不一定。只是一个层级、没有账户直接列出的行，提示的是它下面的文件夹所在的账户。

有两样不是（或不全是）整个文件夹，由 `UnifiedPart` 表示，查询在 `Messages::list_part`：

- **Archive** 除了各账户的归档文件夹，还有 Gmail 已归档的邮件（`UnifiedPart::Archived`）。Gmail 归档只是去掉 `\Inbox`
  （见[标签](labels.md)），没有对应的文件夹，所以取 All Mail 里不带 INBOX、Sent、Drafts 标签的。All Mail 本身还包含收件箱
  和已发送的邮件，不能并进来（它也不单独成行，见上）。Sent 或 Drafts 在 Gmail 设置里对 IMAP 隐藏时，邮件的标签照样存着
  （见[标签 / 存储](labels.md#存储)），仍认得出。
- **Flagged** 按 `\Flagged` 列每个账户的邮件（`UnifiedPart::Flagged`），不管在哪个文件夹，因为少有服务器为它设文件夹；
  和 Gmail 的"已加星标"一样不含 Trash 和 Junk。服务器上带 `\Flagged` 的虚拟文件夹里是同样的邮件，不再列。它不对应
  任何文件夹，加了旗标的邮件可能在任何一个里，所以选中时请求一次完整同步（`Place::spans_folders`、
  `MailClient::sync_if_older`，见[同步 / 打开的文件夹](sync.md#打开的文件夹)）；任何文件夹变了都重读
  （`Source::spans_folders`，和搜索一样）。

两者的未读数没有触发器维护，读侧栏时现数（`AccountOverview::gathered_unread`）；只有一个账户时不列
统一文件夹，也就不数。

统一文件夹的身份由 `catmail-types` 的 `UnifiedFolder` 决定：有角色的文件夹按角色合并（`Role`），其余文件夹（`Path`）
和 Gmail 用户标签（`Label`）按层级路径的各段合并，不管服务器用什么分隔符，所以用 `/` 和用
`.` 分层的同名文件夹会合在一起；标签不和同名文件夹合并。角色文件夹下的子文件夹从最近的角色文件夹算起
（`Archive/2026` 和 `Archives/2026` 合成 Archive 下的 `2026`）；INBOX 和 Drafts 下的放在最上层，所以 `INBOX.` 前缀的
服务器上的 `INBOX.Projects` 和别的账户的 `Projects` 合在一起。身份要看整个账户的文件夹才能定，引擎和侧栏都用
`UnifiedFolder::each`；侧栏一次分好组再算计数，不为每个统一文件夹重新扫描。

`MailClient::list_unified` 按与单个文件夹相同的顺序和游标分页。选中时同步、移动时的 `shown_in` 和刷新都用
`Place::folders`（Flagged 除外，见上）：在统一的 Inbox 里移动 Gmail 的邮件，看作是在它账户的 INBOX 里看的，移到
别的标签会去掉 INBOX。打开窗口时默认选中统一的 Inbox，原来的位置不在了时也回到这里。统一文件夹不归某个账户，所以
没有新建、改名、删除的菜单，也不能作为拖动目标；统一的 Junk、Trash 的右键菜单只有清空这一项。

每个账户先列有角色的文件夹，顺序固定（Inbox、Drafts、Outbox、Sent、Archive、All Mail、Important、Flagged、Junk、Trash），
名字用角色名（`FolderRole::label`）而不是服务器上的名字；不论嵌套在哪（Dovecot 的 `INBOX.Sent`）都提到这一层，
原父级没有其他内容时去掉（`folders::AccountFolders`）。其余文件夹按服务器的层级跟在后面。

- **Gmail 的用户标签单列一节**"Labels"。"所有邮件"在 IMAP 中隐藏时，账户名下面一行说明并告诉用户怎样恢复
  （见[位置与标签 / 界面](labels.md#界面)）。
- **Drafts 合并本机草稿和其他客户端写的草稿**，按时间排在一起：本机草稿（`drafts` 表）是可编辑的草稿行；服务器
  Drafts 文件夹里不是本机草稿副本的邮件（`MailClient::list_server_drafts`，怎样认出副本见
  [草稿与发信](sending.md#同步到服务器)）在列表里同样是草稿（`Row::ServerDraft`，在读 Drafts 列表时就标好，其他列表里的邮件行不是草稿）：选中后右栏工具栏出现 **Edit**，位置和样式与本机草稿的一样，调用
  `MailClient::import_server_draft` 把它变成本地草稿（收件人含 Bcc、回复线程头、格式化正文、内嵌图片和附件），
  随后在写信窗口打开。服务器上的那封在草稿改动之前不变，没动过就关闭窗口等于什么都没发生（见
  [草稿与发信](sending.md#编辑其他客户端写的草稿)）。这个 Edit 只在阅读栏显示的就是选中的这封草稿时出现
  （`opened::edits`）：从阅读栏点开了它所在会话的另一封邮件时，Edit 编辑的会是用户没在看的那封。列表里按回车或双击
  编辑的是选中的那一行，不看阅读栏。一行能不能编辑、编辑打开什么，由 `catmail-frontend` 的 `ComposeFrom::editing`
  回答，界面只读结果。普通文件夹
  里的邮件没有这个 Edit。计数是两者之和。
  `Place::folders` 对 Drafts 返回这个文件夹，所以和其他文件夹一样，选中时同步、有变化时重读列表。`Source::shown_in`
  也是它：Gmail 上从这里移到别的标签会去掉草稿标签，移走后就是普通邮件。
- **Outbox 只在有待发邮件时出现**，有被拒绝或未确认的条目时带警告图标。
- Sent、Junk、Trash 不显示未读数。
- **折叠**：只有一个账户时默认展开，多个时默认折叠，选中某处时展开它的账户；有子文件夹的行可以收起。
  账户标题和文件夹行尾都是同一个折叠按钮（`buttons::fold_button`，同一列），它向读屏报出展开与否。点账户标题整行就折叠（它没有别的
  事可做），但标题不是键盘焦点的一站（`focusable(false)`），Tab 只停在折叠按钮上；文件夹行单击是选中，双击才同时折叠，单击折叠只能点按钮。
  收起和展开有动画：账户的地点、文件夹的子文件夹放在 nsh-base 的 `Collapsible`（`reveal`）里，裁剪区域的高度
  弹簧式收拢、展开（180 ms 响应、临界阻尼），下面的行跟着移动；箭头转 90°（240 ms，`motion::chevron`）。所以模型里
  折叠的账户和文件夹也带着它们的地点和子文件夹（`Heading::open`、`Item::open` 说是否显示），视图收拢完才移除。
  减弱动态效果时立即收起、展开。
- **右键菜单**新建、重命名、删除文件夹和标签，Junk、Trash（账户的和统一的）里有邮件时还有
  "Erase Junk mail"、"Empty Trash"，确认后永久删除其中全部邮件，F2 重命名选中的（见[文件夹与标签的管理](folders.md#界面)）。
  菜单是原生的 `popup_menu`，删除确认是应用的确认对话框（`form::confirmed`）。
- 顶部是 Compose（Ctrl+N），底部是 Settings 和一行连接问题（登录被拒、超出下载限额、连不上、发不出去；
  发不出去时列出每个发不出的地址），截断时悬停显示全文；Flatpak 或 Windows 版有更新时，这一行最后是更新的按钮
  （见[后台运行](background.md#更新flatpak)、[Windows](background.md#更新windows)）。
- 选中只改颜色、图标换成填充的，不改字重；设置对话框的导航用同一种行。

## 邮件列表

列表的数据模型和读取状态机位于 `catmail_frontend::mailbox::list`（涵盖来源分页、按天分组、重读后选中保持、按标记勾选以及行内文字格式化），均配有表驱动测试：

- **展示快照（`Listing`）**：保存已拉取的行、按天分组以及扁平化的条目索引。条目只记录日期标题和行下标，翻页加载时仅向尾部追加，不会把已有行重新复制一遍。
- **读取与搜索状态机（`ListModel`）**：负责切换来源时作废旧请求、用 `Coalesce` 保证同一时间只进行一次读取、管理搜索框输入停顿（`typed` / `paused`：防抖期间若有新按键则取消搜索，清空输入则回到原先选中的位置，结果与当前一致则不动）、决定何时向服务器查询（`server_search`：若用户已离开本次搜索则放弃）并合并服务器补充结果，以及在读取完成后由 `Removal`、`Reveal`、`Reselect` 决定新的选中行、清理失效勾选和判断是否补读（`loaded`）。
- **视图绑定（`mailbox/listing.rs` 与 `mailbox/list/`）**：`listing.rs` 负责发起读取并把结果喂给模型，随后将 `Listing`、选中行、勾选集合和“正在加载”分别放进 nsh 的 signal；`mailbox/list/` 只消费这些 signal 并渲染列表。其中“正在加载”放在单独一个 signal 中，避免同步刷新状态切换时连带重算整张列表。

- **按会话分组**（#553，Settings › Reading 的 `Group messages by conversation`，默认开，改了立即从头重读）：文件夹和统一文件夹的列表一行一个会话，是会话在这个列表里最新的那封，带着其余的（`ConversationRow`，由 store 分页时给出，见[存储](storage.md#列表顺序与分页)）；搜索结果、草稿、发件箱不分组。
  - **行上显示**：多于一封时在标记区显示封数（"2 messages"，`list::count_label`）；只要有一封未读就按未读显示，有一封加了旗标或带附件就显示对应图标（`ConversationRow::flags`、`count`、`has_attachments`）。行的身份仍是那封最新邮件的 id，勾选集合里放的也是它。
  - **对行的操作作用于它代表的全部**（`ConversationRow::messages`）：悬停按钮、勾选后的批量命令、拖动；读信区显示的是这一行自己的那封时，工具栏和快捷键也是（`opened::acted_on`）。从读信区点开会话里的另一封后，工具栏和快捷键只作用于那一封。范围限于这个列表里的那几封，已发送里的回复不动。打开一行只把它自己那封标为已读。
  - **选中跟着会话走**：正在读的那封所在会话来了新邮件，它的行换成新邮件的行。重读后选中的 id 不再是某一行自己的、而在某一行的 `others` 里时，`Select::Follow` 选中那一行但不打开它：读信区留在原来那封（记成"从读信区打开的"），新邮件出现在正文下面。通知点开的邮件（`Reveal`）同样按"这一行是否包含它"找；它已经不是会话里最新的那封时（点通知前又来了回复），选中那一行、打开的是它自己（`Select::OpenUnder`），不是行上那封。
  - **过滤下翻页**：已显示的行（`ListFilter::also`）翻下一页时也带上。否则 Unread 下打开一个会话（最新那封变已读）后，会话里更早的未读会在后面的页里再成一行，两行代表同一批邮件。
- **按天分组**：列表（都是新的在前）按本地日期分组，标题是 Today、Yesterday、今年的"Monday, October 12"、
  更早的"October 12, 2025"，没有日期的归到 No date；行里只显示时间。只合并相邻的同一天，顺序不是按日期时
  一天会出现两次标题。⚠️ 标题是列表里的普通行，不吸顶：nsh 列表的 sticky header 只能在建表时给一次，而分组
  随数据变。分组按的是哪个时区、哪天是今天（`Calendar`）记在 `Listing` 里：时区变了、或者过了午夜，就按新的
  `Calendar` 重新分组（`Listing::regroup`）。`clock::calendar()` 读它会订阅时区和日期：午夜由一个等到第二天开始
  的计时器发现，最多等 10 分钟就再看一次，因为计时器不算电脑睡眠的时间。
- **时间**在系统的时区里、按系统的 12 / 24 小时设置显示，两者都来自 nsh 的 `locale_settings()`：
  `clock::clock()` 把它映射成 `catmail_frontend::format::Clock`（`format::zone`：时区名经 jiff 的时区数据库查成
  `TimeZone`，`GMT+01:00` 这类偏移直接换算，都不是时用系统的），每个窗口算一次，列表、读信区的头部和发件箱都是；读它会订阅，改了设置或换了时区立刻跟着变。头部
  因此只存时间戳，显示时再格式化。命令行和回复里引用的那行"On … wrote"照旧用系统时区和 24 小时。
- **两种行形**：读信区关着时列表独占窗口宽度，一行排开：发件人（草稿是收件人）一栏、主题、标记、时间；打开后
  改成两行：发件人和时间在上，主题在下，最多两行，颜色较淡（字重只表示未读）。nsh 列表按行量高度，两行时主题
  按实际行数占高。刚打开（或刚关上）的那封留在原处，见下文右栏的打开、关上。
- **悬停**：一行排开时，指针所在的邮件行紧跟主题显示与读信区工具栏相同的命令按钮，标记和时间左边显示收件人
  （To，没有时 Cc）。悬停的行整个列表记一个，不是每行一个：一个单元格滚到别的行时不会带着指针状态。
- **头像**：发件人名字的首字，底色按地址从主题的六个色相里挑（同一个人颜色固定）。行里的头像也是勾选框。
- **勾选多封**：除了选中（读信区显示的那一封）还有一组勾选的邮件，两者互不影响。点头像或按 X（Gmail 的键）
  勾选；邮件来源的标题左边是勾选框（勾选列出的全部）和视图菜单。按 Ctrl+A（macOS 上是 ⌘A）勾选
  列出的全部，和标题的勾选框一样；焦点在搜索框或邮件正文里时，这个键仍是选中文字。
  用鼠标勾选和别的列表一样（规则在 `catmail_frontend` 的 `list::Checks`，勾选和范围的起点在一起）：
  - **Ctrl 点（macOS 上 ⌘ 点）一行**：只勾选或取消这一封，不打开它。点头像、按 X 也是这样。
  - **Shift 点一行或头像**：从上一次单独勾选或取消的那封（起点）到这一封，连两端一起。起点是勾选上的，这一段就都勾选；
    起点是取消掉的，这一段就都取消。例如全选后取消第 2 封，再 Shift 点第 4 封，第 2 到第 4 封都取消。
  - **再 Shift 点别处**：范围的另一端移到那里，上一段改过的先还原。先 Shift 点到第 5 封，再 Shift 点第 3 封，第 4、5 封
    回到原样；单独勾选过的不受影响。
  - 起点不在列表里了（归档了、换了视图），Shift 点只勾选这一封，并从它重新起算。
  换来源、视图或搜索时勾选和起点一起清空。有勾选时标题后面的说明换成对它们的工具栏，
  紧跟标题；这一行固定为工具栏按钮的高度，勾选时列表不跳动。勾选框与上面同步按钮的图标、下面日期标题的文字左对齐。
  标记按全体算：都已读才是 Mark as unread，否则对全部设上。Archive 只对能归档的那些；Move to 要求都属于一个账户；
  Delete 中要永久删除的一起确认一次。移走、删除、归档后不再勾选，标记后仍勾选；不在新读到的行里的不再勾选；
  换来源时全部清空。
- **视图过滤**：勾选框旁的菜单（All、Read、Unread、Flagged、Unflagged，原生 `popup_menu`，当前项打勾）只列出
  按标记过滤的邮件。按钮是漏斗图标（Heroicons `funnel`），不是 All 时换成填充的漏斗、主色，后面跟视图名。过滤
  在引擎里做（`ListQuery::filter`，搜索经 `SearchQuery::page`），分页跟着过滤后的行走；重读时已显示的
  行放进 `also` 一起列出，读过的邮件不会在 Unread 里从指针下消失、打开的那封也不会关掉，直到换视图或换来源。
  换来源时回到 All。Unread、Flagged 走只有这些行的索引，不必每次重读都走完整个文件夹（见
  [存储](storage.md#列表顺序与分页)）。
- **未读只靠字重**；**Gmail 的用户标签**是主题后面的小标签，最多两个、其余计数，不显示正在看的那个。
- **搜索**：停顿 200 ms 才搜索；本地结果先显示，1 秒后再问服务器（`search_server`），它找到本地没有的再读一遍
  （见[问服务器](storage.md#问服务器)）。Ctrl+F 聚焦搜索框，选侧栏时清空搜索。搜索框获得焦点时提前登录
  （`connect_for_search`）。有输入时搜索框右端有清除按钮（实心的 x-circle，同 AppKit 的搜索框）：清空、不等停顿
  立即回到所选位置，并让搜索框失去焦点，键盘回到列表。
- **行的增删有动画**：重读已显示的列表（新邮件到了、移走或删除了一封）前调 `animate_layout`（`motion::glide_rows`），
  留下的行滑到新位置（240 ms），新来的行淡入。换来源、翻页时不做；列表随读信区开关变形时也不做（`motion::still_rows`，见下）。日期标题按日期和它是这天的第几段作身份（`LineKey::Day`），上面多了行时跟着滑，而不是换一个标题淡入。
  减弱动态效果时没有动画。
- **右栏打开、关上**：列表与右栏（读信区）按顺序错开变化（`list::follow_selection`），减弱动态效果时则直接切换：
  - **动画时序**：打开时，列表先一步到位（变窄、切换为两行形式并用不带动画的 `scroll_to_index` 把选中行放回原处），晚一帧右栏再以 240 ms 从右侧滑入覆盖让出的区域；关闭时先让右栏滑出（`motion::glide_over`），滑完列表才变宽，防止变宽的列表与滑行中的右栏重叠。若动画期间再次开关，前一次切换作废。
  - **锚定选中行位置**：在列表变形前通过行内透明锚点视图（`AnchorRef`，创建后晚一帧才能排出位置）量出选中行的位置：通常保持顶边原地不动；离视口底边不足 40 点时固定底边向上长，避免被挤出视口；原本仅露出一半的行则完整滚入视口；若行尚未创建（如通过通知跳转到列表靠下的邮件），打开时滚到视口中央、关闭时不滚。
  - **防止列表行与布局变形同时滑动**：从触发开关到列表完成变形的提交发出前，重读列表禁止触发行滑动动画（`motion::still_rows`，由 `glide_rows` 自行检查）。否则若同步恰好在此时重读，行滑动动画会与变形和回位滚动叠在一起，导致列表停在开头之前（顶部出现一大块空白）。早期没有行增删动画时，变形和滚回原位在同一次提交里一步完成，不会触发这个问题。
  - ⚠️ **不要让列表行一边滑动一边滚动**：nsh 只会让行跟随它自己内部的滚动偏移（`list_motion.rs` 里的 `ScrollBy`）保持不动，而不顾外部滚动命令——不带动画的滚动会让滑动中的行整体跳变，带动画的滚动在 macOS 上既走独立曲线又会被列表自身的 `ScrollBy` 再次叠加位移（`scroll_by`：“an animation in flight moves along”）。此前尝试过四种办法均行不通：滑动时滚向中央（先闪到中央再滚回顶上）、滑完再滚（先被挤出去再跳回来）、先用静止滚动钉住再改布局（macOS 上只要中间有提交触发重排就会脱落）、以及改完布局下一帧再动画滚入（先往上滚再被挤到底）。
  - **web view 宽度冻结与遮罩策略**：由于 web view 每次改变宽度都会触发页面重排，右栏关闭期间会冻结在上次打开时的宽度，拖动边框或改变窗口大小都不重排；若关闭期间窗口宽度变了，只等下次打开时重排一次（首次打开前 web view 为空，按目标打开宽度计算）。不用 `invisible` 隐藏，因为停画的 web view 重新绘制时会先闪一帧黑屏；关闭时右栏仍保留上一封内容，滑出屏幕后再清空，关闭期间仅对读屏软件隐藏。
- Escape 关上读信区。
- **始终显示读信区**：Settings › Reading 的 `Always show the reading pane`（默认关，立即生效）让 `list_open` 和 `pane_open` 恒为真，列表保持两行和固定宽度，右栏始终打开。开关关着时保留原来的开合动画、锚定和宽度冻结；开关开着时 `list::follow_selection` 跳过开合过渡，只把新选中但未挂载或已滚出视口的行滚到视口中央，已显示的行留在原处。什么都没选中时隐藏工具栏（macOS 上留下它那一行，窗口照样从那里拖动），读信区显示 "No Message Selected"（关着时不显示，避免滑出时闪出）；选中草稿或发件箱条目时由它们的面板盖住读信区，不挂这句提示；清空选择立即撤掉草稿 / 发件箱面板，露出空读信区。

## 读与改

命令模型位于 `catmail_frontend::mailbox::commands`，直接基于当前账户列表（`&[AccountEntry]`）计算 `Applies`（可用状态）、命令名称、“Move to”目标文件夹列表、永久删除的确认文案以及被拒改动的说明。

- **统一的改动描述（`Change`）**：每项改动描述目标邮件、要调用的引擎操作（`Op`，由 `Change::run` 分派至对应 `MailClient` 方法）、失败提示模板（`Change::failure`：“Couldn't {what}”，与删除文件夹、发件箱动作同一格式）、是否可能导致邮件离开当前列表（`may_remove`，除标记操作外均为 true），以及执行后是否取消勾选（`unchecks`，归档、移动、删除为 true）。
- **状态查询与执行入口**：快捷键的作用对象由 `opened::keyed` 决定（勾选的行所代表的，否则读信区的命令所作用的 `opened::acted_on`：选中行自己那封开着时是这一行代表的全部，否则是读信区打开的那一封）；仅跟踪选中邮件是否离开由 `ListModel::expect_removal` 处理；一封邮件“在哪个视图下被查看”（影响 Gmail 移动时去掉哪个标签以及列表行省略哪个标签名）由 `Source::shown_in` 给出（列表行按账户预先缓存一份 `shown_in_each`）。所有变动操作——包括命令栏、“Move to”与“Labels”对话框以及“打开即标为已读”——最终都通过 `listing::run_change` 统一执行（先按 `Change` 取消勾选、登记预期移除、调用引擎、失败时弹通知）；`mailbox/commands.rs` 只负责画按钮和决定下发什么 `Change`。

- **三处同一套按钮**：读信区工具栏、勾选工具栏、悬停的行都由 `commands::group` 生成，只显示图标，按用途分组：
  位置（Archive、Delete、Move to）；标记（已读 / 未读、Flag）；读信区另有内容（Show remote images、Open in
  browser）和回复（Reply、Reply all、Forward）。Reply all 只在它比 Reply 多写给人时显示（`can_reply_all`）。
  Forward 旁边一个窄的下拉箭头（`buttons::menu_button`）弹出菜单：Forward、Forward as attachment。常用的转发仍是
  一次点击，作为附件转发不常用，放在菜单里。
  哪些可用、开关显示哪一面由 `Applies` 按这些邮件算，一个工具栏的几组共用一份。
- **Labels 不在这套里**：它只改一封邮件，不是 `MessageCommand`，只有读信区工具栏在位置一组后面单独放一个按钮
  （Gmail 账户才有，`commands::can_edit_labels`），快捷键 L 也只对读信区打开的那封（`commands::edit_labels`）；
  勾选工具栏和悬停的行没有它。要三处一致，得先定多封勾选时 Labels 怎么改（只许一封，或者对话框按"全部有 /
  部分有 / 都没有"三态显示）。
- **快捷键作用于勾选的邮件**：E、Delete / Backspace、Ctrl+Shift+M / U / L 有勾选时对勾选的，没有时对读信区
  打开的那封（`opened::keyed`）；读信区工具栏的按钮同样；L（Labels）、回复、转发（Ctrl+R、
  Ctrl+Shift+R、Ctrl+Shift+F）只对打开的那封。打开的通常就是选中的那封，从读信区打开了同会话的另一封时是那一封
  （见[读信](#读信)）。列表按会话分组时，选中行自己那封开着，命令作用于这一行代表的全部（行上的封数说明了范围），
  点开了另一封就只作用于那一封（见[邮件列表](#邮件列表)）。
- **打开即已读**（设置可关）：只在用户选中、或移走后打开下一封时标记，刷新后恢复选中不算。
- **归档 / 删除 / 移动后打开下一封**（`list::Removal`）：命令先记下要移走的邮件，刷新后它仍是选中的那封却
  不在了，就按身份选中原来排在它后面、现在还在的第一行。邮件不一定离开：Gmail 上在"所有邮件"里移到标签、在
  Work 里归档，它还在列表里。会不会离开由存储列出邮件的规则决定，前端不预测：调用返回时改动已经提交，列表再读
  一次，邮件还在就不再等、选中不变；调用失败也不再等。每次有自己的编号，只有最近一次算数。
- 已在 Trash（或账户没有 Trash）时删除是永久的，先确认（`DeleteOutcome`）；其余可逆的操作不确认。能否归档、
  移到哪些文件夹由 `MovePlan` 判断，基于账户的文件夹列表而不是侧栏的顺序。
- **"Move to"、"Labels"对话框**：输入即过滤，上下键和 Enter 或点击选。Labels 点一个立即加上或去掉，对话框留着；
  勾选跟着列表里这封邮件现在的标签（被拒绝后撤销的、同步拉到的也一样），这封邮件不再是选中的那封时关掉。
  标题右边的关闭按钮或 Escape 关掉它。
- **把邮件拖到侧栏的文件夹上**（`mailbox/drag.rs`，nsh 0.10.0 的视图间拖放）等于对它"Move to"那个文件夹：能不能放、
  放下后做什么都用 `commands::movable`，所以规则和对话框一样（同一个账户、`MovePlan` 认为有变化；Gmail 上拖到
  标签是改标签）。拖的是邮件的行；这一行勾选着时带上所有勾选的（`Listing::dragged`），没勾选就只有它自己。拖动的值
  只记起点那一行的 id，带的是哪些邮件在问文件夹收不收、以及放下时各读一次列表。跟着指针的预览是一封时的主题、
  多封时的数量。收这次拖动的文件夹在指针经过时和选中的行一样亮起（窗口的 `drag::Over`）；nsh 的
  `data-drag-over:` 只有 class 写法，Rust 的样式构造器里没有对应的，所以用 `on_drag_enter` / `on_drag_leave` 记。
  拖动由 nsh 的核心跑，不经平台的拖放：三个平台和无头测试里是同一套，Escape 取消，指针靠近列表或侧栏的边缘时自动滚动；
  拖不出窗口，草稿和发件箱的行不能拖。
- **服务器拒绝的改动**：`ChangesRefused` 后 `dismiss_settled` 在一个写事务里取出并忘掉失败或冲突的改动，逐条
  以通知说明，不会重复。窗口打开时和漏收事件之后也查一次。先读一下有没有，没有就不占写连接。

## 读信

读信区（`mailbox/reader/`）：工具栏、标题、头部、正文、附件，在同一个滚动区里。头部的模型（`reader::Header`、附件的
名字、保存对话框的起始目录）在 frontend。

- **会话**（#556 第 3 步）：读信区显示打开的那封所在会话的其余邮件，各一行（发件人、摘要、时间），点一行就在
  原处打开那一封。
  - **显示哪些**（`catmail_frontend::mailbox::conversation::Conversation`）：引擎给出会话的所有行
    （`MailClient::conversation`，连同各行的 Message-ID），前端从中挑：同一 Message-ID 的副本只显示一封（打开的
    那封优先，其次没被丢掉的，再次与打开的那封同文件夹的）；Trash、Junk 里的和草稿（Gmail 上草稿在 All Mail，按 Drafts 标签认）不显示，除非打开的那封就在
    那个文件夹里。行从不合并，这只是显示。
  - **布局**：打开的那封上面是"Earlier messages"一节，列比它早的；正文和附件下面是"Newer messages"一节，列比它晚的。
    每一节有标题，和打开的那封之间隔一条线，没有邮件的那一节不显示。
    每一节先列离打开的那封最近的 3 封，其余的收在一行"5 more messages"后面，点一次多列 3 封。
    例：打开 9 封里最新的一封，上面列第 6、7、8 封，再上面是"5 more messages"；点一次变成第 3 到 8 封和"2 more messages"。
    这一行在离打开的那封远的那一头：上面一节在最上，下面一节在最下。换一封打开，两节都回到 3 封。
    同一时间只展开一封的正文，用的还是那一个 web view（每多一个 web view 多一个渲染进程）。
    （`Conversation::side`、`more_label`。）
  - **打开的不等于选中的**（`mailbox/opened.rs`）：已发送里自己的回复在收件箱的列表里没有行，所以"打开的是哪封"
    单独记（规则在 frontend 的 `conversation::Opened`，窗口里的 signal 在 `opened.rs`），列表的选中不动。它记着是在哪封选中的邮件下、从哪个文件夹打开的：选中别的行就回到那一行的邮件；打开的
    那封被删除或移走（行没了，或换了文件夹），也回到选中的那封，和列表里一行离开后的表现一致。
    "打开即已读"对这样打开的邮件同样生效。
  - **何时重读**：同账户任一文件夹的 `MessagesChanged`（`conversation::reads_again`）以及漏收事件之后，
    一次只读一遍（`Coalesce`）。读的是一次索引查找，不经列表的节流；读到的和上次一样就不写 signal。窗口里只存读到的
    所有行，显示哪些是从它、打开的那封和账户的文件夹算出来的（`opened::conversation`），所以文件夹变了不用重读。
  - **还没做**：对整个会话的操作（"Archive conversation (3)"这样带数量的菜单命令）、列表按会话分组（#553）。
- **头部**：发件人头像；收件人一行只列名字，"Details"展开完整的 From / To / Cc / Reply-To / Date；Gmail 用户标签。
- **附件**：列出非内嵌部分，点击后弹系统保存对话框（文件名经 `safe_filename`），需要时先下载，写文件在另一个
  线程。
- **在浏览器打开**：清洗后的 HTML 写成独立页面（`embed_inline_images` 嵌进已加载的内嵌图片，CSP
  `default-src 'none'; img-src data:; style-src 'unsafe-inline'`，`no-referrer`），经 `MailClient::hand_off`
  写进数据目录的 `handoff/` 再交给系统浏览器。不带已下载的远程图片。
- **还不支持**：正文的查找。WebKit 没有自带的查找栏，nsh 也没给 `WebKitFindController`，要自己用注入脚本做。
  选中、复制、全选是 WebKit 自带的。

### 正文在 web view 里

有 HTML 部分就显示清洗后的 HTML，否则把纯文本转义后放进 `<pre>`（`catmail_frontend::html::BodyPages::page`），都在同一个 web view 里。
web view、图片的应答、远程图片的下载在 `web/`，写信窗口的引文用同一套（见[写信窗口](#写信窗口)）；每个视图在
自己的线程上，各有一份。

- **折叠末尾引用**：回复（有 `References` 头）在渲染前经 `catmail_html::fold_trailing_quote`（纯函数，在清洗和图片改写
  之后）把末尾的引用包进原生闭合的 `<details class="catmail-quote-fold">`，不需要页面脚本；`<summary>` 里的显示/隐藏
  文字由当前语言传入，切换语言会像切换主题一样重建页面。折叠的是"从某一点到最外层末尾引用结束"的一段：
  - 引用是邮件最后显示文字的那个最外层 `<blockquote>`，它后面只能有不显示文字的内容（空行、图片），这些留在折叠块之外。
  - 起点是引用前紧邻的署名行：单独一行、不超过 200 个字符、以冒号（`:` 或 `：`）结尾，并且带数字（日期）或 `@`
    （地址），所以不分语言；正文里引出引用的一句话（"我的决定是暂不批准："）有冒号但没有这两样。带 Gmail、
    Thunderbird 署名 class（`gmail_attr`、`moz-cite-prefix`）的只要求是单独一行。署名写在引用里面的（Apple Mail）只折引用本身。
    "一行"是一个块级元素，或者从上一个换行（`<br>`、块级元素）起的一串文字和行内元素；接在正文同一行后面的
    （`我的决定是<strong>暂不批准：</strong>`）不是署名。文字里的换行符也算换行，因为 `<pre>` 和 `white-space` 会让它显示出来。
  - 起点之前没有显示的文字（转发）、引用后面还有文字（行内回复）、署名和正文在同一个元素里或认不出署名时不折：
    漏折只是页面长一些，错折会藏起正文。"起点之前有没有显示的文字"用 `catmail_html::text` 判断，样式属性或样式表
    隐藏的内容（预览行）不算。
  - 位置靠 html5ever 的 tokenizer 加逐个 token 对回原文得到：每个 token 按清洗器序列化的写法还原，和原文对不上
    （不是清洗器的输出）就不折，输出除了插入的标签与输入逐字节相同。清洗器不放行 `details`/`summary`，邮件自带的进不来。
  - 纯文本正文同理：末尾的 `>` 行加上它前面的署名行；署名行前面必须有空行，折行的署名（分不清上一行是不是正文）不折。
  - 写信窗口的引文预览不调用它。

- **断网**：WebKit 有自己的网络，nsh 只检查顶层导航，不管页面的子资源，所以由页面自己断网：`<head>` 最前面
  一条 CSP `default-src 'none'; img-src data: catmail-image:; style-src 'unsafe-inline'; font-src data:;
  form-action 'none'; base-uri 'none'`（后两项不回落到 `default-src`），加 `no-referrer`。要显示的图片都改写成
  读信区自己的 scheme（`catmail-image:`，见下文[图片](#图片)），由读信区应答，不经过网络。保证从
  "引擎根本没有网络"（Blitz）降成了"靠 CSP 拦"；用探针页（`<img>`、`srcset`、`@import`、`@font-face`、CSS 背景、
  `<link>`、iframe、`meta refresh`……）指向本机 HTTP 服务器验证过：开着 CSP 时零请求。
- **脚本**：页面自己的 JS 关掉（`java_script_enabled(false)`）。注入的脚本（`html::BRIDGE`）WebKit 照样运行，
  WebView2 不行：它关的是 `IsScriptEnabled`，而 Chromium 关了脚本就不调主世界里的回调（Blink 的
  `IsCallbackFunctionRunnable`、定时器的 `ScheduledAction`），注入的脚本只执行顶层那一遍，挂上的事件、定时器、
  `ResizeObserver`、`requestAnimationFrame` 回调一个都不调，页面报不出高度、拦不住链接。只有隔离世界不受影响，
  WebView2 又没有让注入的脚本跑在隔离世界的接口。所以 Windows 上不关 JS（`web::SCRIPTS`），只关页面自己的脚本
  靠 CSP：没有 `script-src`、回落到 `default-src 'none'`，`<script>`、事件属性和 `javascript:` 链接都被拦，清洗也
  先去掉了它们。
  注入的脚本经 `window.nsh.postMessage` 回报：页面高度（`h`）、按 web view 的高度画好了（`p`）、body 的横向滚动
  （`x:<页号>:<偏移>:<clientWidth>:<scrollWidth>`，滚动、尺寸变化、图片到了时有变化才报；偏移从左边算起，从右往左排的
  body 的 `scrollLeft` 在右端是 0、往左是负数，换算过来）、点击的链接（`o`）。限流时
  （Linux）另一段 `html::WATCH_IMAGES` 在页面内容之前注入，回报读信区的每张图片到了或失败了（`l:<URL>`，URL 里
  带页号；`data:` 图片和被拦下的不报），读信区据此放行下一批（见[图片](#图片)）。读信区只在拖横向滚动条时往页面
  注入一句设 `document.body.scrollLeft` 的脚本（`html::scroll_sideways`，同样按方向换算；页面 JS 关着也照样执行：
  macOS 关的是 `allowsContentJavaScript`，Linux 关的是 `enable-javascript-markup`，都只拦页面自己的脚本）。
- **网站数据**：web view 设成 `incognito`，页面留下的网站数据（cookie、存储、缓存）只在内存里，随 web view
  一起没了，不写进数据目录：正文是别人写的 HTML，邮件自己的 JS 虽然跑不了，也不该和应用共用一份持久的网站数据。
  Linux 上是这个 web view 自己的临时 `NetworkSession`（不再建 `$XDG_DATA_HOME/<app id>/webkit`），macOS 上是
  不持久的 `WKWebsiteDataStore`。它随 web view 结束，不影响关窗后网络进程退出（longbridge/nsh#1051）。
- **页面带编号**（`<meta name="catmail-page">`），消息都附上它，读信区只认最后建的那个：空白页、上一封邮件的
  页面晚到的消息不会被当成新页面的。
- **高度**：web view 不滚动，高度跟着页面报的走；标题、头部和正文由外层一起滚。页面自己的 overflow 隐藏：
  macOS 上 nsh 的 `scrollable(false)` 只把滚轮交给外层，不像 Linux 那样隐藏页面的 overflow，页面比 web view
  高出一点（`scrollHeight` 取整）WebKit 就会画出第二个滚动条。报的高度是根元素的盒子（含 body 的外边距）
  向上取整，不用会被取整的 `scrollHeight`，也不用根元素的 `scrollHeight`（不小于 web view 的高度，换到短邮件
  时缩不回去）。比读信区宽的邮件在 body 里横向滚动，body 不纵向滚动。
- **横向滚动条**：body 自己的横向滚动条画在 body 底部，也就是整封邮件的末尾，要纵向滚到底才看得见（#355）。
  所以页面把它藏起来（body 的 `style` 属性里 `scrollbar-width: none`，不认它的 WebKit 用
  `body::-webkit-scrollbar { display: none }`），回报横向滚动（`x`），读信区在滚动区底部自己画一条
  （`web::Sideways`），和外层的纵向指示条一个样子、一样来去：页面或外层滚动时、鼠标在读信区上移动时
  （Linux 上是移到滑块上时；macOS 的“显示滚动条”设为“滚动时”就不随鼠标出现）出现，停下 700 ms 后 300 ms
  淡出；拖动滑块、点滑块旁边都会让页面横向滚动。滑块的长度和位置是 `catmail_frontend::html::Sideways` 算的。
  触控板横向滑动、Shift + 滚轮照旧由 body 自己滚。⚠️ 没让外层两个方向一起滚：nsh 的滚动区只沿一个方向，
  两个方向都滚只有 `zoomable` 且后端支持缩放时才行，macOS 和 Linux 后端都不支持。写信窗口的引文同样处理。
- **压制邮件自带的高度与定位**：根元素和 body 的高度固定为 `auto`，`min-height` / `max-height` 压回
  `0` / `none`（不少营销邮件写 `html, body { height: 100% !important }`，会让根元素一直等于 web view 的当前
  高度、长不高），`position` 固定为 `static`（防止绝对定位的 body 脱离文档流）。这些高度、定位和 overflow 都
  写在 `<html>`、`<body>` 的 `style` 属性里：`style` 属性里的 `!important` 比任何样式表里的都优先，邮件盖不
  掉。邮件里的元素用 `100vh` 定高时 vh 就是 web view 的高度，页面和 web view 会互相撑高、没有尽头；清洗时就丢掉
  取决于视口高度的声明和 `@media` 块（见[正文 / 清洗](bodies.md)的“视口高度”）。
- **链接**：只把 `http` / `https` / `mailto` 交给系统打开（`is_openable_link`），不在页面里导航。
- **不离开页面**：web view 设置 `allow_navigation([])`，nsh 在请求发出前就会拒绝所有 `http` / `https` 顶层导航（三平台一致），远程页面载不进来；但 nsh 不管拖入的 `file:` 等其他 scheme，且给 Rust 应用的默认策略会放行它们，因此其余逃逸路径由应用自己拦截：
  - **链接与拖放拦截**：点击链接由注入脚本 `BRIDGE` 交给系统打开；不显示链接右键菜单（否则 WebKit 的“打开链接”会在 web view 里加载无 CSP 保护的远程页面，“下载链接文件”会把文件存盘），空白处与文本复制菜单保留；拦截页面上的 `dragover` / `drop`，防止拖入的链接在内部打开（从页面向外拖链接保留）。
  - **兜底重载（`StaysOnPage`）**：一旦 `on_load_start` / `on_load` 报告的 URL 不是当前加载的页面（WebKit 正常应报 `about:blank`，WebView2 的 `NavigateToString` 报装有页面的 `data:` URL，而页面自身无法导航到 `data:`），就立刻重新加载当前页面（保持页号不变，并在 HTML 末尾交替增删一个换行以免同内容被忽略）。重载期间暂停再次触发，直到新一页的 `BRIDGE` 报出高度或首帧绘制完成为止（不等页面完全载完，因为未放行的远程图片请求会一直挂起）。
- **正文高度有上限（Linux）**：正文的 web view 自己不滚动，高度撑到页面那么高。WebKitGTK 把整个 web view 画进一块 GPU 缓冲区，缓冲区高不过纹理上限（常见硬件是 16384 设备像素）。更高时缓冲区建不出来（`Failed to create GBM buffer`），而且之后不管换成什么页面都不再出帧：读信区的标题照常换，正文停在旧画面，直到重启。2 倍缩放下约十屏长的邮件就会碰到。所以 web view 最高到 16000 设备像素（`web::view_height`，按屏幕缩放向上取整换算成点）；页面更长时只显示到这里，下面一行说明邮件太长，带"在浏览器中打开"。这种邮件少，没有为它做正文内滚动。写信窗口里的引用同样有上限，不带说明。macOS 和 Windows 的 web view 分块绘制，没有上限。
- **Windows 的遮挡判断**：Chromium 判断窗口有没有被别的窗口挡住，挡住就不再出帧。在一些虚拟机和远程会话里它
  会误判，WebView2 于是一帧也不画，`requestAnimationFrame` 也不跑：正文一片空白，`p` 永远不来，打开 DevTools
  才画出来。启动时（`main` 最前面，还没有别的线程）经 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` 给它
  `--disable-features=CalculateNativeWinOcclusion`（`web::set_up_webview2`）；用户自己设了这个变量就不动它，加在后面
  可能顶掉用户的 `--disable-features`。WebView2 的 loader 本来就从这个变量读附加参数；要不要遮挡判断是应用的
  取舍，不归 nsh 管。代价是窗口被挡住时页面照样画。
- **一个 web view 一直用**：WebKit 每个新 web view 起一个渲染进程（约 100 MB PSS，还要建一次 bwrap 沙箱），
  最后一个没了就结束它。所以读信区和它的 web view 随主窗口一直存在，换邮件只往里载入新页面；没选中邮件时
  读信区放在列表下面、web view 里放一个空白页（`html::blank_page`），开窗时渲染进程就先起好。开窗后点开第一封，
  内容约 2 帧就出现（原来约 13 帧）。⚠️ 不用 `invisible` 藏起来：一阵没画的 web view 再画时，WebKit 画好之前
  先闪一帧黑；也不能不排版，nsh 只让有尺寸的原生控件可见，WebKit 只往可见的 web view 里载入页面。
- **换邮件不闪与加载提示**：载入时继续显示上一封，像浏览器换页，WebKit 把旧页面留到新页面画好；超过 250 ms
  （`STAYS_SHOWN`，比如要从服务器下载正文）或之前没有显示内容时，藏起旧正文和附件，若列表里有这封信的摘要就先
  显示头部并在正文位置显示转圈（没有摘要时头部也藏起），web view 上盖一层与页面同色的遮罩，等新页面在自己的高
  度上画好（`p` 报的高度够了，`catmail_frontend::html::tall_enough`）再一起显示，最多等 1 秒。web view 的背
  景设成页面的背景：WebKit 自己的底色是白的，画好之前会露出来。

### 图片

页面里的图片由读信区经 nsh 的 URL scheme handler（`url_scheme`，macOS 上是 `WKURLSchemeHandler`，Linux 上是
`webkit_web_context_register_uri_scheme`，Windows 上是 WebView2 的 `WebResourceRequested`，longbridge/nsh#3748）
应答，浏览器引擎自己读字节，不再编成 `data:` URL 写进脚本。

- **URL**：建页时 `catmail_html::serve_images` 把 `cid:` 图片和前 `MAX_REMOTE_IMAGES` 张远程图片改写成
  `catmail-image://app/<页号>/cid/<Content-ID>` 和 `catmail-image://app/<页号>/remote/<URL>`（URL 按 `remote_image_url`
  的写法），同时返回改写了的远程 URL（读信区要下载的就是这一批，不再单独过一遍清洗）。三个平台一个写法：scheme、
  固定的主机 `app`、路径。WebView2 注册 scheme 时带 authority（不带的话 Chromium 只给 `<img>` 读），会把
  `catmail-image:x/y` 读成 `catmail-image://x/y`，只有带主机的写法各个 web view 都原样交给 handler（nsh 的文档、
  gallery 的 `gallery://app/logo` 也是）。路径分层，URL 解析器会去掉点段：只有 `.` 或 `..` 的 Content-ID（RFC 2392 里不合法）
  那张图不显示，请求解析不出来就丢掉；别的 Content-ID 里的 `/` 都编码了，出不了自己那一段。
  键里除 unreserved 字符外都百分号编码：URL 解析器对这样的 URL 不再改写，页面请求时的写法和建页时一样，读信区
  按它解析回来（`ServedImage`）。别的 URL 照旧，CSP 拦下。只有 `<img>` 有图：清洗不保留 `background` 属性和样式
  里的 `url()`（见[正文](bodies.md)），表格布局邮件的 `<td background="…">` 背景图不显示。
- **应答**：handler 在平台主线程上调用，不在视图里，所以只把请求经 channel 交给视图里的任务；它问
  `catmail_frontend::html::BodyPages`（它也给页面编号、建空白页）：这封邮件已经有的图片（取到的内嵌部分、缓存里的或用户点了才下载的远程
  图片）立即应答，没有的请求先留着，图片来了再应答。远程图片在用户点"Show remote images"之前一直不应答，页面里
  就是空的；点了以后下载到的逐批应答，下载失败的继续留着，按钮回来时可以再试。换邮件不撤这些请求：旧页面在新
  页面画好之前还显示着，应答失败会闪出破图；它们随旧页面被 WebKit 取消，下一个页面的请求来时丢掉。页号不是当前
  页面的请求直接丢掉（失败）。字节是 `Arc<[u8]>`，应答不复制。
- **限流（Linux）**：WebKitGTK 读取自定义 scheme 响应时按每块 8 KB 逐块通过 IPC 发给网页进程，且网页进程每收到一块就重绘一次正在显示的图片。几十张数 MB 的照片同时应答时，网页进程会忙上一两秒并阻塞切换下一封邮件（实测 25 张共 48 MB 的邮件切到下一封要等 3 秒，首图约 1 秒才出；改走网络进程大块 HTTP 加载仅需几十毫秒）。
  - **并发控制**：Linux 上限制同时传输的图片不超过 1 MiB（`IMAGES_IN_FLIGHT`，单张超过 1 MiB 的单独传），按页面请求顺序放行；每当页面发回图片就绪消息 `l` 时再放下一批；若存在积压图片，每 3 秒检查一次进度，超时未收到回报则放行剩余队列以防卡死。限流后首图降至 35–93 ms，切换最多约 0.37 秒（剩余开销来自 8 KB 分块传输）。
  - **独立过渡模块**：限流逻辑隔离在 `html::pacer` 中（仅由 `BodyPages` 调用），待上游 WebKitGTK 改为大块读取后即可整块移除。未放进 nsh 的 Linux 后端是因为光靠 `WebKitWebResource::finished` 限流不够，切换邮件时必须立刻掐断旧页面的图片队列（否则切走后放出一张大图会让 WebKit 完整解码并拖慢新导航约 0.5 秒），而只有应用知道何时切页（`BodyPages` 换页号时立即清空队列并忽略旧页回报），nsh 只能猜测且会改变所有应用的默认加载行为。macOS 上 nsh 直接把整张图作为单个 `NSData` 交给 `WKURLSchemeHandler`，不存在此问题，因此不限流（限流反而妨碍并行解码）。此前还测过“传完前隐藏图片”和 `decoding="async"`，均无改善。
- **内嵌图片**：取 `MessageBody::inline_parts`，具体判定规则见[正文与附件](bodies.md)，读信区不另加条件。打开邮件时先显示文字，内嵌部分逐张拉取并随时应答页面请求；纯文本邮件不拉取。
- **远程图片**：建页时由 `serve_images` 列出正文引用的远程图片。缓存已命中的（`cached_remote_images`）直接应答；其余在用户点击“Show remote images”后交由 `MailClient::fetch_remote_images` 下载（限额见[正文与附件](bodies.md)），按完成顺序逐批应答、按钮转圈，若一张都未成功则提示原因并恢复按钮。该授权仅针对当前这封邮件的这一次打开，切走邮件时下载任务随视图任务取消，不记住发件人。
- 页面因外观变化重新建页时，新页面的请求都会立即应答：图片已缓存在 `BodyPages` 中，页面无需内联任何字节。

### 深色

深色主题下正文默认以深色展示：建页时 `serve_images` 在改写图片的同一遍遍历中（见[正文 / HTML 清洗与深色改写](bodies.md#html-清洗与深色改写)）把邮件颜色按用途搬到主题调色板上，即使邮件自带 `prefers-color-scheme: dark` 深色样式也会一并调整，防止少量深色规则压不住行内黑字；只有颜色使用了 CSS 变量（`var()`）的邮件无法安全转换，会按原样以浅色显示（若自带深色样式声明则按深色显示）。纯文本没有自有颜色，始终跟随主题。页面的默认底色、文字色和链接色由我们的样式表提供（邮件自身样式优先），具体采用浅色还是深色外壳样式由 `catmail_frontend::html` 根据 `serve_images` 返回的 `dark` 标志决定（读信区传入的 `Appearance` 包含浅色颜色，深色主题下另带调色板和深色颜色）。外观切换时页面会重建，并保持当前滚动位置不变。

## 写信窗口

写信的模型在 `catmail_frontend::composer`（`ComposeFrom::start`、From 的选项、字段解析、`Lifecycle` 决定何时保存 /
发送 / 关窗、`OpenComposers` 按草稿登记窗口），`composer/` 只有界面。每个写信窗口的视图跑在它自己的 nsh 线程上；
窗口由外壳开关（`shell::opened`、`composer_closed`），视图（`composer::root`）由开窗的主窗口交给外壳。

- **开着的草稿只由窗口改**：`ComposeFrom::start` 用 `edit_draft` 打开草稿，窗口的保存、附件、发送都经
  `Opening::editor`（`DraftEditor`）做；别处（MCP 的 agent）这时改不了、发不了它。`start` 一并返回的 `EditMark` 由外壳
  连同窗口放在 `COMPOSERS` 里，窗口移走即放开，见[发信 / 身份](sending.md)。
- **每封草稿一个窗口**：再次打开同一草稿时激活已有窗口；正在读的草稿也记下，连点两次 Edit 也只有一个窗口。
- **一开始就是草稿**：新邮件 `create_draft`、回复 `reply`、转发 `forward`，窗口编辑的总是一个已存在的草稿。
  什么都没改就关闭时删除它；没改就发送照常发出。关窗总是经过 `Lifecycle::finish`，什么都存好了也一样：那时删掉
  正文里已经去掉的图片的附件。
- **自动保存**：停顿 800 ms 就 `update_draft`。引擎对后台上传另有静默期（`draft_upload_delay`），边写边存不会
  每次都在服务器换一份副本。
- **对同一草稿的引擎调用不重叠**：发送、关闭、丢弃等正在进行的保存和附件增删结束后，再做"最后一次保存 +
  发送 / 删除 / 关窗"。
- **地址**：只存解析得了的（`parse_addresses`，与发送时同一规则），显示用 `format_addresses`。自动保存时解析
  不了的栏保留上次存下的值；发送时报错；关闭时有解析不了的栏就提示并不关窗。
  - 打开别的客户端写的草稿时，收件人输入框里除了草稿的地址，后面还可能跟着那个客户端没写完的收件人（比如
    `bob`），让用户接着补完（`Opening::recipients`；详见[发信](sending.md#编辑其他客户端写的草稿)）。这时
    输入框一打开就不是合法的地址列表，所以只看不改就关窗口时不提示，改过之后才提示。
- **收件人建议**：开窗时读一次 `MailClient::address_book`（只读本地：最近的邮件，不含垃圾邮件和已删除；草稿；自己的
  身份；写过信的排在前面），之后每次编辑都在内存里同步过滤（`composer::recipients`），所以建议总是对应屏幕上的文字。
  只看最后一个地址，拆分用 `split_addresses`，与 `parse_addresses` 同一规则。Enter 取高亮的一项：默认是第一项，但已经
  输完整的地址不高亮任何项，按 Enter 不会被换掉，要用方向键选。列表是 `focusable(false)`：点它不会让输入框失焦
  （失焦就收起建议）。
- **From**：`draft_senders` 给的身份，不止一个时是下拉框（原生 `popup_menu`）；选了别的账户的身份，草稿搬到那个
  账户。收到账户的增删改（或漏了事件）时重读身份和存下的草稿，已输入的内容不动。
- **关窗**：关窗按钮、Ctrl+W、Escape 都走同一流程。GTK 的 `close-request`（macOS 的 `windowShouldClose:`）总是
  拦下，交给视图决定，视图存好后请外壳销毁窗口。
- Ctrl+Enter 发送；附件可选文件（Ctrl+Shift+A）或拖进窗口。
- **模板**：底栏的 Templates 菜单（有模板时才显示）把正文插入光标处：只有一行时并入光标所在的段落，多行时各成一段。模板的主题只填入空的 Subject，回复的 “Re:” 和已输入的主题不会被换掉。模板在 Settings › Templates 管理，见[主题与设置](#主题与设置)。
- **正文是富文本**：nsh 的 `RichEditor`（ProseMirror 的移植，`composer/rich.rs`），starter kit 去掉任务列表
  （邮件里显示不了勾选框）。底栏有加粗、斜体、下划线、项目列表、编号列表、链接，按钮按选区的状态高亮；其余格式
  （标题、引用、代码）用 starter kit 的快捷键和 Markdown 式输入规则。窗口的快捷键（Ctrl+Enter、Escape、Ctrl+K）
  由平台的键表先拿走，编辑器的同名绑定（Mod-Enter 换行）不起作用；链接对话框开着时 Escape 只关它。
  - **链接**：starter kit 的 `link` 只是 mark，行为在 nsh 的 `link::link` 插件里，另外加上：输入的网址在空格或回车
    后变成链接、粘贴的文本里的网址也是，选中文字后粘贴网址链接选中的文字，按住 Ctrl/Cmd 点链接打开。没有协议的
    补 `https://`。底栏的链接按钮（Ctrl+K）问地址（`rich_text::link_href`：没有协议的补上，邮件地址补 `mailto:`）：
    有选区就链接选区，光标在链接里就改整个链接，都没有就把地址本身作为链接写进去；清空地址去掉链接；
    `javascript:` 这类 nsh 不许的地址对话框说不行、不关。
  - **格式的样子由应用给**：和 Tiptap 一样，RichEditor 的节点和 mark 自己没有样式，加粗只有在 `classes` 说它
    `font-bold` 时才是粗的。`rich::classes` 按节点、mark 的名字给出 Tailwind 类（标题、引用、列表留出左边放标记的
    空间、代码、链接等），尽量接近收信端显示的样子；测试检查每个类 nsh 都认识、每个名字都在 schema 里。
  - **打开**：解析时保留空白（`Whitespace::Full`），缩进、连续空格、Tab 照写的保留。草稿有 HTML 就解析它；纯文本草稿（CLI 和 agent 写的）按行转成段落
    （`rich_text::text_to_html`）。`>` 开头的行是用户自己写的，照原样是文字，不当引用：回复、转发的原信是
    [引文](sending.md#引文)，不在正文里。
  - **保存**：从编辑器的文档（ProseMirror JSON）写出 HTML（nsh 的 `doc_to_html`），同时按同一规则写出纯文本
    （`rich_text::doc_to_text`：一段一行、引用加 `> `、列表加 `* ` / 序号、链接后附地址），一起存进草稿。用户
    没动过正文就存草稿原来的文本和 HTML：打开一封纯文本草稿再关掉，不会把它改存成 HTML。
  - **图片**：底栏的图片按钮选图片文件，粘贴的图片（截图）和文件管理器里复制的图片文件也放进正文，别的文件
    当附件（是不是图片按 `named_as_image`，与引擎同一个判断）。图片经 `DraftEditor::attach_image` 存成草稿的内嵌附件（有 Content-ID），编辑器的文档里就是
    `cid:` URL，和草稿、发出的一样；显示时从它在 BlobStore 里的文件读（`attach_image` 一并返回，打开时
    `DraftEditor::images` 一次取齐，`rich_text::Images`）。内嵌附件不在附件栏里。
    **远程图片不显示**：nsh 自带的图片显示（`image`）会直接从网上取图，不经过读信区的 CSP 和"Show remote images"；
    在引文里回复、打开带着这种图片的草稿、从网页粘贴、输入 Markdown 的 `![](…)` 时，跟踪像素就会告诉发信人信被读了。
    所以编辑器的 `image` 节点由 `rich.rs` 的 `ImageView`（NodeView）显示，只加载 `Images::shown` 给的：草稿自己的
    图片（`cid:` → 文件）和 `data:`；别的都是按它要的宽高留出的空框，文档里仍是原来的 URL，照样发出。规则只在显示
    这一处，图片从哪条路进文档都一样。
    **粘贴的 HTML** 里草稿发不出的图片去掉（插件 `PastedImages` 的 `transform_pasted`，`Images::drop_unsendable`）：
    别的邮件的 `cid:`、读信区的 `catmail-image:`、本机文件（`file:`、路径），否则收件人看到坏图或本机的路径；草稿
    自己的 `cid:`、`data:`、`http(s):` 的留下。
- **引文**（`composer/quote.rs`）：回复、转发的原信在编辑器下面，一条横栏：展开 / 收起、回复的署名（转发显示
  "Forwarded message"，取自其他客户端草稿的引文显示 "Quoted text"：署名在引文里面）、在引文里回复、去掉引文。默认收起；展开后和正文各占一半高度，上面是转发的头部（`QuoteHead::Forward`，名字一列、值一列），下面是
  原信，和读信区一样显示（`web/` 的 web view 和页面，CSP、深色、内嵌图片从草稿的附件文件读，远程图片缓存过的
  直接显示、其余点按钮才下载，`html::RemoteImages` 两处共用）。web view 第一次展开时才建，之后收起只是藏起来：
  每建一个 web view WebKit 就起一个渲染进程。编辑器的单一滚动区里放不下它：编辑器只把光标滚进自己的滚动区，外面再套一层滚动
  时打字打到底下会看不见光标。
  - **去掉引文**：窗口记下，随下一次保存一起存（`Written::quoted` → `DraftChanges::quote = Some(None)`），和附件的
    删除一样不能撤销；只有引文显示的图片等关窗时删（`drop_unshown_images`）。
  - **在引文里回复**（Gmail 的 "Respond inline"）：引文的头（转发的头部一行一段，名字加粗）和原信（回复放进引用）按 schema 能表达的部分接到正文
    末尾（`rich_text::quote_to_html`、`Rich::answer_in`），同时去掉引文，两者在同一次保存里，草稿不会两边都没有
    或有两份。纯文本原信的 `>` 按层数转成嵌套引用，和发信同一个函数（`catmail_html::quoted_text_html`）。这一步
    不进编辑器的撤销历史：引文已经去掉，撤销掉接上的内容就两边都没有了。原信的样式、表格布局会丢，只有用户选了这一步才会。
- **退出**前先让每个写信窗口走关闭流程（`OpenComposers::close_all`），有一个关不了（地址要改、保存失败）就不退出，
  那个窗口留下。写信窗口只管"关不关得了"，不知道退出这回事（见[后台运行 / 退出](background.md#退出)）。

## 发件箱

条目的状态决定右栏给出的选择：可用的由 `OutboxStatus::can_*` 判断，措辞、先后、要先确认的在
`catmail_frontend::outbox`，`mailbox/outbox.rs` 只画出来。右栏的 To / From / Queued 也由它给出（`outbox::facts`）：
From 是条目实际发出用的身份（`OutboxEntry::identity`），叫法和写新邮件时的 From 选项一样（在所有账户的身份里区分）；发件箱里还有条目用着的身份删不掉，
所以总找得到。排队中可以 Send now（`flush_outbox`）或 Back to drafts
（`cancel_outbox`）；被拒绝的可以改回草稿或重试；已发出但没存进 Sent 的可以重试保存或放弃；**发出后未确认
（unknown）的从不自动重发**，由用户选 Mark as sent、Send again（先确认可能重复）或 Back to drafts。

## 主题与设置

- **设置**（界面语言、关窗后常驻、新邮件通知、外观、浅色 / 深色各自的主题、打开即已读、始终显示读信区、邮件模板、远程图片缓存、MCP 服务）是这个
  前端的偏好，存在配置目录的 `settings.json`（`CATMAIL_CONFIG_DIR` 可换），不进引擎的数据库。读写在
  `catmail_frontend::settings`：写入经临时文件替换（rename 前 fsync），在后台按顺序进行，晚到的写不会把旧设置写回去。
  读的时候逐个值解析，解析不了的值（手改的、更新的版本写的）取默认，其余保留；这样的文件在被覆盖前先复制成
  `settings.json.bad`。文件读不了（或者复制不了）的这次运行不写回。写回时把设置合并进读到的那个对象，
  不认识的键（更新的版本加的设置，包括嵌套在 `mcp` 里的）原样留着。
- **三栏宽度**（`panes.sidebar` / `panes.list`）也记在 `settings.json`，由 `catmail_frontend::settings::layout` 的
  `PaneWidths` 表示，不让 frontend 依赖 nsh 的几何类型。使用时把越界的栏宽夹到范围内（侧栏 192–384 pt、列表
  256–640 pt），非有限值退回默认。拖动手柄只改窗口内的 signal，`on_drag_end` 写回设置；重开窗口时按保存值初始化栏宽。
- **主窗口位置**不记进设置：主窗口用 nsh 的 `Window::restore_bounds(true)`，nsh 把它的大小、位置和模式（普通、最大化、全屏）记在自己的
  应用存储里，重开时按当前显示器调整；应用不保留自定义 placement 类型或窗口变化监听。窗口管理器不让窗口自己定位置时（比如 Wayland），位置由它决定。
  这份存储是 nsh 数据目录里的 `storage.json`，目录名取根组件的 app id（`shell::app::root` 设成 `APP_ID`；不设的话 nsh 用 `default`，会和别的 nsh 应用共用）：
  Linux `$XDG_DATA_HOME/net.yangkx.catmail/`，macOS `~/Library/Application Support/net.yangkx.catmail/`（和默认的数据目录是同一个），
  Windows `%APPDATA%\net.yangkx.catmail\`。它不跟着 `CATMAIL_DATA_DIR` 走，也不进备份。
- 配置目录（设置文件所在的目录）只由外壳持有（它的 `SettingsFile`）。别的部分要在里面放东西时（MCP 的 token、
  主题、Flatpak 开机启动记下的答复、Windows 上应用的图标），外壳把目录作为参数交给它们（`shell::config_dir`、
  `tokens`、`themes_dir`）。`catmail-frontend` 不再存一份全局变量，所以只有这一种取法。
- 设置和主题是进程级的（`shell/`）：窗口的视图和窗口外的部分都读，设置对话框从主窗口改。改了就写回文件，
  所有窗口（包括写信窗口）随之更新：应用的根跟随设置，把主题设成 nsh 的 token（`set_tokens`）、外观
  `set_color_scheme`、文字大小 `set_font_scale`。
- 设置放在 `catmail_frontend::settings::watched::Watched` 里：视图读当前值和开始跟随在同一把锁下，改设置、排队写文件、
  通知跟随者也在同一把锁下。两个窗口的线程同时改设置时，各视图按改的先后收到，最后停在最新的值上，文件写的
  也是最新的；读和跟随之间的修改不会漏掉。外壳里的 MCP 状态也用它。
- **Ctrl+,** 打开设置。
- **文字大小**：Appearance 里选一档，任何窗口里 Ctrl + / Ctrl − / Ctrl 0 逐档调整。设置里存的是档位
  （`text_size`，14–18，16 是默认），`Settings::font_scale` 把它换成 nsh 的 `set_font_scale`（nsh 0.10.0 起
  `run_app` 的应用也能调）：默认档传 `None`，跟随系统的文字大小；其余各档是档位 ÷ 16，代替系统的。只有文字跟着变，
  间距、图标和固定的高度不变（nsh 给整个界面缩放的 `set_ui_scale` 只在嵌入的 `AppView` 上）；邮件正文在 web view 里，
  保持邮件自己的字号。
- **主题都从终端调色板推导**（`catmail_frontend::settings::theme`）：背景、前景和 16 个 ANSI 色推导出全部颜色；内置主题
  也写成调色板。导入按内容识别 Alacritty、kitty、Ghostty、WezTerm、Windows Terminal、iTerm2、foot、Xresources、
  base16 / base24 和主题 JSON，结果写进主题目录（可手工修改，启动时读取）。主题文件的格式沿用 gpui-kit 的主题
  JSON（GPUI 版留下的，已有的主题目录照样能用），frontend 不依赖它。推导只写 GUI 读的键（下一条的映射表和
  设置里的主题卡片），gpui-kit 组件的键（`button.*`、`tab.*`、`table.*` 等）不再写；文件里有的照样加载、忽略。
- **映射到 nsh**（`shell/theme.rs`）：nsh 的主题是 shadcn 的 token。gpui-kit 的颜色键一张表映射到 shadcn 的 token，
  再加上应用自己的（`warning`、`link`、`list-hover`、六个色相等），浅色主题给浅色外观、深色给深色，经
  `set_theme_overrides` 给每个视图。nsh 读不了的颜色值（手改坏的主题文件）跳过，那个 token 用 nsh 的默认值。
  旗标、头像、徽章、发件箱的警告都用 token，不写死颜色。
- **跟随系统外观**是 nsh 自带的（Linux 上经 XDG portal）。
- **界面语言（i18n）**：支持英文（`en`）、简体中文（`zh-Hans`）、繁体中文（`zh-Hant`）、日语（`ja`）、韩语（`ko`）、西班牙语（`es`）、法语（`fr`）与德语（`de`）：
  - **翻译归属与注册**：所有文案归属 `catmail-gui`，`catmail-frontend` 只返回抽象的 `i18n::Text`（翻译键加参数、原样显示的文本，或按当前语言 `list.separator` 拼接的列表），本身不持有语言目录也不知道当前语言。翻译文件 `crates/catmail-gui/locales/*.json` 通过 `include_str!` 编进 `catmail-gui`，在应用根由 `Root::translations` 交给 nsh（繁体另以 `zh-TW` / `zh-HK` / `zh-MO` 登记，否则 nsh 会回退到简体 `zh`），并通过 `set_locale` 应用设置。macOS 在 `packaging/macos/Info.plist` 中声明 `CFBundleLocalizations` 供系统识别。
  - **语言选择与即时切换**：默认 `Language::System` 由 nsh 按系统语言列表匹配，未命中时回退英文；用户也可在 Settings › General 手动切换并写入 `settings.json`。`shell::i18n` 的 `t` / `tf` / `text` 与 nsh 的 `t!` 一样在视图和 `effect` 中自动订阅语言变更，使得所有打开的窗口、列表日期分组、托盘菜单以及 macOS 菜单栏（含 nsh 内置标准菜单项）无需重启即可即时切换；点击回调、异步任务、对话框与系统通知则使用不订阅的 `t_now` / `tf_now` / `text_now`。共用控件接收 `shell::i18n::Label`（可为 `Text`、原样 `String` 或读 signal 的闭包）。
- **远程图片缓存**属于引擎的数据目录，不是偏好：Settings › Reading 显示它占多少，"Clear image cache"清空。
- **Templates**：设置对话框的独立分区管理保存的邮件模板（名称、默认主题、正文，可增删改，删除前确认）；模型在 `catmail_frontend::settings::templates`，界面在 `windows/settings/templates.rs`，和设置一起存在 `settings.json` 的 `templates`。
- **Rules**：整理到达邮件的规则、等待审核的草稿和屏蔽的发件人，见[规则与屏蔽 / GUI](rules.md#gui)。规则和屏蔽列表是
  主窗口读到的状态（`windows/rules/`），跟着引擎的事件重读，设置页、读信区和侧栏都读它；规则的对话框也在那里，
  主窗口和设置页都能打开。
- **Agents**：给 AI agent 的 MCP 服务（开关、端口）和令牌，服务由外壳在自己的线程上托管，见
  [MCP / GUI 托管](mcp.md#gui-托管)。
- **General（备份与恢复）**：最底部一组放 Back up 与 Restore（共用[登录页](#登录页)的 Restore from a backup 流程），界面实现在 `windows/backup.rs`，文案在 `catmail_frontend::settings::backup`，架构与暂存重启机制见[备份与恢复 / 前端](backup.md#前端)。
  - **防重入**：同一时间窗口里只执行一项备份/恢复操作，进行中两个按钮变灰。设置对话框一直开着：确认框、进度框挂在窗口根上，层叠在设置之上，备份完成的提示跟着最上层的对话框显示。
  - **选项与进度**：Back up 先由 `backup::options_dialog` 询问两个 `form::toggle` 开关（均默认关闭，不记入设置）：开启“包含密码”后才展开两个口令框（由 `backup::new_passphrase` 校验非空与一致性），点 Continue 再弹保存框（默认名 `catmail-<日期>-<时间>.catmailbackup`）。对话框的回答均通过 await 获取，取消则什么都不写，任务末尾统一清掉“进行中”状态。仅完整备份在读写期间弹出 `backup::progress_dialog`（含 `form::progress` 进度条与 Cancel，跟随 `backup::Job`），取消不算错。
- **Accounts**：账户列表、Add account；发件身份的默认、改名、删除、"Server saves to Sent"、Add sending address。
  密码账户和有自己登录的发件身份（`Identity::own_login`）多一个钥匙按钮（Change password），打开重新输入密码的
  对话框（见[登录页](#登录页)）。
  确认文案在 `catmail_frontend::settings::accounts`。
- **About**：应用图标（各系统显示的浅色版，`catmail_frontend::system::APP_ICON`）、名字、版本和构建时的 commit
  （`catmail_core::commit`，开发构建不问 git，只显示版本）、网站和仓库地址（`Cargo.toml` 的 `homepage` 和
  `repository`，上下各占一行，点了在浏览器里打开），最下面一行版权（年份同 `LICENSE-MIT`，作者是 `Cargo.toml` 的 `authors`，
  各语言都不翻译）。版本一行可以选中复制，报 bug 时用。

## 登录页

没有账户时自动打开、不能离开，Settings › Accounts 的 Add account 也能打开。先选登录方式：这个构建配置了的服务商
各一个按钮（Sign in with Google / Microsoft，在浏览器里登录，见 [OAuth](oauth.md#gui)），和 Sign in with
password；一个服务商都没有时直接是密码表单。内容在窗口里居中，左上角的返回图标回到上一步，第一步从设置打开时
回到邮箱（没有账户时没有）。密码表单调用 `MailClient::add_account(.., Verify::Login)`。之后由后台同步做首次同步；密码或服务器填错不会留下账户行或孤立的密钥环条目。账户的登录失效时，侧栏底部
多一个 Sign in again，在对话框里重新登录；密码被服务器拒绝（或密钥环里没有密码）时是 Enter password。

- 重新输入密码（`login::enter_password`）用的是 `form.rs` 那个只要一行字的对话框，`NameRequest::masked` 把输入
  遮住：标题 "Password for <地址>"，Cancel / Save。从两处打开：侧栏底部连接说明旁的 Enter password，和
  Settings › Accounts 的钥匙按钮。是谁的密码由 `catmail_frontend::login::PasswordOf` 说：账户的，或有自己登录的
  发件身份的；谁有密码可给只在它的 `of_account` / `of_identity` 里判断（密码账户、`Identity::own_login`），设置里
  的按钮和 `connection_note` 都问它（类型在 `catmail-types`，`catmail_frontend::login` 只是再导出，CLI 的提示也用它）。侧栏的按钮来自 `connection_note` 的 `Remedy::Password`：同步的登录被拒
  （`kind == Auth`）且是密码账户时是账户的；发信被拒时看是哪个地址，它有自己的登录就是它的，否则是账户的。
  OAuth 账户的 `Auth`（服务器不收 token）没有按钮，那不是密码能解决的。Save 调 `PasswordOf::set`
  （`set_account_password` / `set_identity_password(.., Verify::Login)`）：提交时转圈，服务器不收就留在对话框里
  说明原因，收了才存、才关。
- **Restore from a backup**（`windows::backup::restore`）：当尚未添加任何账户时出现在登录页第一步下方（同时复用给 Settings › General 的 Restore 以及库打不开时的错误页），交互流程如下（完整暂存、重启与多端约束见[备份与恢复 / 前端](backup.md#前端)）：
  1. **选文件与口令解锁**：先通过系统打开对话框选定文件，在后台线程读清单（`backup::inspect`）；若为加密备份，先弹出单行密码框（可 await 的 `form::ask_name` / `form::asked_name`）在对话框保持打开时直接调用 `backup::unlock` 校验：口令错误就留在对话框内提示重输，校验通过返回 `Some((Key, 清单))`，用户关闭对话框返回 `None` 并放弃流程。
  2. **确认与执行**：弹出确认对话框展示备份日期、账户列表、将替换的内容与密码来源（`catmail_frontend::settings::backup::restore`，区分本机是否已有账户）；确认后调用 `MailClient::stage_restore` 暂存（带邮件的备份同步弹出进度框）、停止设置写入（`shell::stop_saving_settings`）并写回配置目录，随后触发重启（`shell::restart_restored`）。若配置写回失败，先用提示框（`form::told`）说明库已暂存而配置沿用旧值，再强制重启。重启后由引擎通过 `MailClient::restored` 弹出“已从备份恢复”提示。
- 进行中不能取消：`add_account` 一旦开始就会写入，此时离开也撤销不了。
- 字段怎么读、端口的默认值（与 CLI 相同）、提交的状态和登录页的步骤在 `catmail_frontend::login`
  （`AccountValues`、`IdentityValues`、`Submission`、`SignInPage`）；表单只检查端口格式，其余由引擎的校验负责。登录也检查 SMTP。
- 登录页和发件身份的表单共用字段；任一字段按 Enter 提交。对话框的外框、按钮和只要一行字的对话框（文件夹的
  名字、发件身份的名字、重新输入的密码）在 `form.rs`：提交时转圈，失败留在对话框里说明原因，存好才关。

## 窗口里的通知

`toast.rs`：窗口右下角一叠，最新的离角最近，过一会儿自己消失；被拒的改动、出错（"Couldn't …"）都在这里说。
一条通知可以带一个按钮（agent 起草了规则时的 Review），按了就做那件事并收起这条。
⚠️ nsh-base 只有无样式的 toast 原件，样式和计时是我们的。系统通知（新邮件）见[后台运行](background.md#系统通知)。

## 图标

[Heroicons](https://heroicons.com)（MIT），只把用到的 SVG 放在 `crates/catmail-gui/assets/heroicons/`（附许可证），
`include_str!` 编进程序，用 nsh 的 `svg` 画，`currentColor` 跟随所在处的文字色（`icons.rs`）。选中的行换成填充的
那一版。应用图标在 `crates/catmail-frontend/assets/app-icon/`：托盘用其中的模板图，打包时由它生成 `.icns`。

## 调试用的环境变量

不改设置就能截图、检查（`CATMAIL_GUI_SETTINGS=rules` 这样的值直接打开设置的那一页）：`CATMAIL_GUI_APPEARANCE=dark|light` 强制外观，`CATMAIL_GUI_LANGUAGE=system|en|zh-Hans|zh-Hant|ja|ko|es|fr|de` 强制语言，`CATMAIL_GUI_OPEN=<序号>` 打开列表里第几封，
`CATMAIL_GUI_HTML=<文件>` 用这个文件的 HTML 替换正文（检查页面能加载什么），`CATMAIL_GUI_SETTINGS` 一打开就开设置，
`CATMAIL_GUI_UNFOLD` 展开所有账户。`CATMAIL_GUI_FRAMES` 让右栏每次开关后记一行动画的帧（`motion::meter_frames`）：
第一帧等了多久、帧间隔的 p50 / p95 / 最大值、丢了几帧（间隔超过中位间隔（屏幕的刷新周期）的 1.5 倍算丢，n 倍丢 n - 1 帧），
打到 stderr 和日志文件。改动画时拿它比数字，不凭感觉；debug 构建的数字不代表发行版。

## 测试

纯逻辑在 `catmail-frontend`，表驱动测试，不用编译 GTK 和 WebKit（见[测试](testing.md#gui)），读信区的正文页面
也在那里测（`html`：CSP 在正文之前、图片改写成读信区的 URL、纯文本转义、消息协议的解析、页面编号、哪些请求
什么时候应答）。
这个 crate 自己测几处不经窗口的（页面高度够不够、主题映射、图标、编辑器的正文、系统唤醒的解析），
窗口则由 `src/tests/` 用 nsh-testing 无头驱动：一个 `Headless` 跑应用的根和它开的每个窗口（`shell/headless.rs`），
读信、写信、设置、文件夹对着假服务器走一遍（见[测试](testing.md#gui)）。

## 已知问题与上游

- **常驻时的内存**：GTK 常驻时仍连着显示服务器。WebKit 的渲染进程和网络进程都已随最后一个 web view 退出
  （longbridge/nsh#1051 及 `incognito` 临时会话），实测数字见
  [后台运行](background.md#引擎属于应用不属于窗口)。
- **拖动分隔条**：三栏的宽度由应用自己记，用 nsh-base 的 `resize_handle`。⚠️ 它的 `h_resizable` 快速来回拖时会丢掉
  拖动结束，之后分隔线错位；所以每次拖动从开始时的宽度算起，丢了结束也不会累积。
- **WebKitGTK 按 8 KB 一块读 scheme 的应答**（[WebKit bug 330624](https://bugs.webkit.org/show_bug.cgi?id=330624)）：
  图片多的邮件靠限流缓解（见上文[图片](#图片)），切换仍比 HTTP 加载慢。WebKitGTK 改成按大块读之后，Linux 也可以
  不限流。
- **右键菜单的作用域**：菜单由 `Scope::open_menu` 在它的选项要写的状态所在的作用域下打开（窗口、令牌表单、
  规则表单），打开它的行在菜单开着时重做，选择照样生效（#472）。文件夹和规则的菜单用 `Scope::open_menu_while`，
  对应的文件夹或规则被删了就关掉：nsh 0.9.0 起菜单随显示它的 owner 销毁而关（longbridge/nsh#4484），所以菜单从
  作用域下的一个 effect 里显示，这个 effect 只在“还在吗”变了的时候重跑，同步、重载数据而东西还在时菜单不动。

### 升级 nsh 时核对

应用里有些值抄自 nsh 的内部实现，nsh 改了不会报错，只会悄悄对不上。升级 nsh 时逐条看一遍：

- Windows 的 Ctrl+Q：nsh 不用应用菜单也接它（或让应用绑）以后，去掉 `win32.rs` 的 `WH_GETMESSAGE` hook。
- Linux 的 SIGTERM 现在由 nsh 直接关窗口：nsh 让它也经过 `on_quit_request` 以后，写信窗口就能先存（见[后台运行 / 退出](background.md#退出)）。
- nsh 的 Linux 通知在沙箱里走 portal、GNOME Shell 和 portal 的点击（`ActivateAction`）也回到应用以后，Linux 也换成
  nsh 的：去掉 `system/new_mail/linux.rs` 和 `gtk.rs` 的 `own_app_id`（见[后台运行 / 系统通知](background.md#系统通知)）。
