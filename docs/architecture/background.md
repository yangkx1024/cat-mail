# 后台运行

[← 架构](../architecture.md)

> 状态：常驻与单实例唤起、引擎自己发现睡眠、GUI 听系统唤醒、新邮件事件与系统通知（Linux / macOS / Windows）、
> 托盘（nsh 的：Linux StatusNotifierItem / macOS 状态栏与 Dock 角标 / Windows 通知区域）、`--background`、开机启动
> （macOS / Linux / Windows）、应用内更新（Flatpak / Windows）均已实现。⚠️ Windows 的托盘、toast、开机启动和更新
> 还没在真机上确认过；macOS 换成 nsh 的通知后也还没在真机上看过。

GUI 关掉主窗口后继续同步、发信、提醒新邮件，并能从托盘、再次启动或通知回到窗口。

## 进程模型：GUI 进程常驻

关掉主窗口后 GUI 进程不退出，只释放窗口；引擎、托盘、通知都在这个进程里。

考虑过"守护进程持有引擎、GUI 经 IPC 连接它"，没有采用，按可维护性也不更好：

- `MailClient` 的八十多个公开方法、事件流、文件交接都要过 IPC，两个进程的版本要配对。
- 守护进程省不掉 UI 循环：macOS 的状态栏图标要 NSApplication 主线程，它实际上还是一个 UI 进程。
- 常驻 GUI 的开销接近守护进程：窗口、它的视图线程和 WebKit 渲染进程都随窗口退出，Linux 上的托盘
  （StatusNotifierItem）和通知都走 D-Bus。⚠️ GTK 常驻时仍连着显示服务器（GPUI 版能断开），实测见下。

守护进程真正的好处是 CLI 能与 GUI 同时使用，这留给"引擎 IPC"（见[与 CLI 的关系](#与-cli-的关系)）。
常驻的部分集中在外壳（`catmail-gui/src/shell/`）和 `catmail_frontend::system::resident`，以后要拆成独立进程时整体搬出去。

## 两个状态

```
有窗口 ──最后一个窗口关闭，且开着"关闭窗口后保持运行"──▶ 常驻
  ▲                                                    │
  └──── 托盘 / 再次启动 / 点击通知 / Dock ───────────────┘
有窗口、常驻 ──Quit（Ctrl Q、托盘菜单、macOS 应用菜单）──▶ 退出
```

- 何时退出由外壳决定，不是工具包：nsh 的 `run_app` 设成 `QuitMode::Explicit`，最后一个窗口关掉后应用的根还在。
  外壳在窗口没了时（`window_removed`）问退出的状态机，要退出时走退出流程（见[退出](#退出)）。
- 设置"关闭窗口后保持运行"（`settings.json`）默认开。关闭时最后一个窗口关掉就退出。默认开，是因为没有托盘的
  桌面（GNOME 未装 AppIndicator 扩展）也能从启动器再点一次回到窗口（见[单实例与唤起](#单实例与唤起)），不会
  "找不回来"。
- 写信窗口也算窗口：关掉主窗口时还有写信窗口开着，就等它们都关掉才进入常驻。
- macOS 上常驻时切到 Accessory 的激活策略（`toolkit::resident`）：没有 Dock 图标，不在应用切换器里，只留状态栏
  图标；显示窗口时（`toolkit::presented`）切回 Regular 并激活应用。`--background` 启动一开始就是 Accessory
  （`AppOptions::activation_policy`），Dock 图标不先闪一下；登录时的启动要到启动完成才知道（外壳在 `run_app` 之前
  观察 `NSApplicationDidFinishLaunchingNotification`，那时启动的 Apple Event 还是当前的），bundle 的 Dock 图标会短暂
  出现。常驻时从 Finder、启动台再打开经 nsh 的 `on_reopen` 回到窗口；Dock 角标照旧设置，回到 Regular 时就在。
- 已知限制：有窗口时（Regular）在别的应用的全屏 Space 里点状态栏图标，图标高亮但菜单不出来；常驻时（Accessory）
  正常。这是 AppKit 对 Regular 应用状态栏项的限制（Apple 开发者论坛 thread 85994，popover 同样如此），弹出时
  切换激活策略无效。DTS 的办法是把状态栏项放进单独的 `LSUIElement` 辅助应用，要多一个进程、经 IPC 拿未读数和
  转发菜单命令，暂不做；有窗口时也一直 Accessory 则没有 Dock 图标、应用切换器和应用自己的菜单栏，也不做。

## 引擎属于应用，不属于窗口

引擎由应用持有（`catmail-gui/src/engine.rs`）：打开中、已打开（`MailClient`）、打开失败或已关闭。窗口来来去去，
引擎一直运行到应用退出；视图用 `engine::opened` 等它打开。外壳（`shell/`）另外记着主窗口、写信窗口、托盘和通知
对主窗口的请求（`Ask`），以及主窗口上次的位置。

不依赖窗口的事件订阅在引擎打开时启动，都在应用的根里：新邮件通知（`system/new_mail/`，见[新邮件](#新邮件)）、
托盘（`system/tray/`，见[托盘](#托盘)）。它们不存 `MailClient`：启动时订阅一次事件，之后每次用到都从 `engine::open` 取（引擎没打开或已在
退出时是 `None`），退出后也就不再发出注定得到 `Error::Closed` 的调用。引擎关闭时事件流结束，它们的循环随之停下。

主窗口关闭时它的视图和视图线程随之结束：列表、读信区、图片都释放，WebKit 的渲染进程也退出。重新打开时新建
邮箱，外壳只记住上次选中的 `Place`（`shell::left_at`），那里已经不在就回到第一个收件箱。期间托盘、通知的请求
（去某处、写信）记着，新的邮箱打开时接过去（`follow_asks`）；记着什么、交给谁是
`catmail_frontend::mailbox::Asks` 的，外壳只持有它。

退出走到哪一步由 `catmail_frontend::system::resident::Quit` 记着，它是个不碰工具包的状态机，退出原因 `QuitReason`
也在那里：要求退出、写信窗口关没关好、信号、最后一个窗口没了、主窗口开不了，都由它说下一步做什么（`Step`），外壳
照着做（`shell/app.rs` 的 `step`）。以前这些判断散在外壳的几个函数和几个静态变量里，只有"最后一个窗口关了"
那一条是纯函数、有测试。最后一个窗口没了时：正在退出就交给退出；没开"保持运行"、引擎打开失败（没有东西可运行）
时退出；否则常驻。常驻 2 秒后（视图线程放掉
它们持有的东西之后）在另一个线程上调一次 glibc 的 `malloc_trim(0)`（`catmail_frontend::system::memory::release_freed`，只在
Linux glibc 上，其他平台什么也不做）：glibc 的堆只能从顶上缩，释放的内存夹在仍在用的块之间，留在进程里。
`unsafe_code` 因此在 frontend 里是 `deny` 而不是 `forbid`，由 `memory` 模块单独放行（还有 macOS 的登录项
`autostart/macos.rs`）。

实测（release，真实账户，Linux），单位 MB，RSS / PSS：

| | 主进程 | WebKit 渲染进程 | WebKit 网络进程 | 合计 PSS |
|---|---|---|---|---|
| 刚启动、还没开邮件（2026-11-05） | 226 / 193 | — | — | 193 |
| 开着窗口读信（2026-11-05） | 280 / 192 | 195 / 107 | 69 / 32 | 约 335 |
| 关窗后、trim 后（2026-11-22，Flatpak，nsh 0.6.1） | 231 / 216 | 退出了 | 退出了 | 约 216 |

常驻时主进程里约 148 MB PSS 是文件映射（程序本身和 GTK、WebKitGTK 的库，能和别的进程共用，也能被换出），匿名内存
约 68 MB。WebKit 的网络进程从不联网（CSP 只放行 `data:` 和读信区自己的 scheme），以前因 nsh 一直持有
`NetworkSession` 而滞留（69 MB RSS / 41 MB PSS，常驻合计约 238 MB PSS）；nsh 0.5.0 起已随最后一个 web view
释放（longbridge/nsh#1051），加上正文 web view 使用 `incognito` 临时会话，关窗后约 50–60 ms 渲染进程和网络进程
均退出。重开窗口时重新拉起网络进程多花约 34 ms（WebKitGTK 2.54.1 / GTK 4.22.4 实测：冷启 web view 首次绘制约
242 ms，网络进程常驻时约 207 ms）。

打开邮箱时不做启动同步（后台同步打开时就完整同步一遍），重开窗口不会多出同步；打开时查一次被拒绝的改动，
正好报告常驻期间被拒绝的。

## 单实例与唤起

常驻之后，从启动器再点一次 catmail 应当唤起已有实例的窗口，而不是显示 "Couldn't open the mail
data"。macOS 上 LaunchServices 把同一个 bundle 的再次打开交给已在运行的那个，点 Dock 图标经
`applicationShouldHandleReopen` 唤回主窗口；但 `cargo run`、命令行直接启动的不经过它，Linux 上 GTK 应用也是
`NON_UNIQUE`（不经 D-Bus 判断唯一），所以自己做，三个平台一样：

- **端点是数据目录里的 Unix socket `gui.sock`**（`catmail-frontend/src/system/instance.rs`），由持有数据目录锁的
  进程监听：目录只有本用户可访问，socket 本身也设成 0600。Windows 10 起也有 AF_UNIX，std 不支持，用 `uds_windows`（zbus 已经
  带进依赖树），三个平台一套代码；没有选 named pipe，那要自己设 DACL。
- **路径太长时放进运行时目录。** Unix socket 路径长度上限约为 100 字节（`sun_path` 在 Linux、Windows 为 108 字节，macOS 为 104 字节）。如果数据目录路径过深（例如传入很长的 `--data-dir`），直接绑定会失败，此时改放到用户自己的运行时目录：Linux 用 `$XDG_RUNTIME_DIR`（通过 `directories` 获取；若环境变量缺失则不启用，绝不放进所有用户可写的 `/tmp`），其他平台用每用户独立的临时目录。socket 文件名取数据目录规范路径的 FNV-1a 哈希，不用 Rust 标准库的 `DefaultHasher`，确保版本升级后新旧进程算出的名字一致。路径长度按规范化后的路径（`dunce::canonicalize`，去掉 Windows 上 socket 无法使用的 `\\?\` 前缀）计算，以免一次启动用长真路径（落到运行时目录）、另一次用短符号链接（找 `链接/gui.sock`）而互相失联。
- **实例仲裁由引擎锁决定**，且在工具包启动窗口前完成，避免窗口一闪而过：
  1. **抢占引擎锁**：先建好数据目录（`Config::prepare_data_dir`，只执行一次；建不成也照常往下走，交给随后打开引擎时报错），再尝试加引擎锁（`Config::lock`）。拿到锁则成为主实例：清理残留 socket、绑定监听线程，并把锁移交给引擎（`MailClient::builder_locked`），引擎打开时不再重复加锁。锁在 `main` 中同步获取，即使数据库迁移还在后台运行，后续启动也能立刻连上 socket。
  2. **已有实例在运行**：若锁被占用，通过 socket 发送 `Activate { activation_token }`，收到答复后退出。
  3. **连接重试**：如果连不上 socket，可能是主实例刚拿到锁、还没来得及绑定 socket，于是每 50 ms 重试一次，最多等 1 秒；仍连不上则说明占锁的是不监听 socket 的进程（如 CLI），继续正常启动并在打开引擎时显示“数据目录被占用”。
  4. **绑定失败兜底**：若主实例自己绑定 socket 失败，只记日志并照常打开引擎；后续启动按第 3 步处理，提示“数据目录被占用”。
  5. **主实例正在退出**：若正在退出的实例在答复里返回 `quitting`（同时附带 `error` 字段，使旧版本启动器仍能照旧报错退出），新启动会循环等待最多 30 秒（覆盖 MCP 最长 5 秒收尾与引擎关闭）：拿到锁即接手成为新实例；每次等待仍需询问 socket，因为一起等着的另一个启动可能先接了盘，届时直接向它交接。GUI 一旦确定退出，立刻关闭请求接收端（`shell/mod.rs` 的 `quitting`，主循环结束后再兜底关闭一次），防止新请求落入无人读取的队列却返回成功（导致启动方误以为唤起成功而退出，最后没有实例运行），或防止在退出途中又弹出主窗口。若因写信窗口未保存而取消退出，接收端保持可用（#325）。
  - 早期 GUI 曾另设一把 `gui.lock`，因为引擎直到 `open_async` 才加锁；后来改为让 `catmail-core` 单独暴露加锁接口，现在整个进程只需一把锁，也不必对外暴露数据目录创建规则。
- **协议**：一行一个 JSON 请求、一行答复，带版本号；版本不同时答复说明原因，而不是解析失败。先只有
  `Activate { activation_token }`，是请求方的 `XDG_ACTIVATION_TOKEN`（只在 Linux 上有）。起初还带请求方的
  `WAYLAND_DISPLAY`、`DISPLAY`、`XDG_RUNTIME_DIR`，但应用不按它们重连（见下一条），没人读，删掉（版本 2）。以后加 `Compose { mailto }`（注册为默认邮件程序时用）、
  打开某封邮件，也可以长成"其他前端经 IPC 连接正在运行的引擎"。
- 收到 `Activate`：打开主窗口（没有时）并放到前面，用请求方的激活令牌，Wayland 上它才能获得焦点。常驻时 GTK
  仍连着原来的显示服务器，不按请求方的显示环境重连。
- Windows 上没有激活令牌：只有用户启动的进程（请求方）能把窗口拿到前台，它连上 socket 后先
  `AllowSetForegroundWindow`，把这个权利让给在跑的应用。
- 监听在一个专门的线程上（阻塞的 accept），请求经 channel 交给主循环上的任务。

## 系统睡眠与唤醒

`Engine::resume` 有两个来源：前端知道系统醒了时调 `MailClient::resume()`；引擎自己发现睡眠（见下）。nsh 0.6.0 的
`wake_count()` 只记在 surface（视图）上，常驻时没有视图就听不到，所以 GUI 自己听（`catmail-gui` 的 `system/wake.rs`，引擎打开后开始，直到退出）：Linux 上是系统总线上 logind 的
`PrepareForSleep(false)`（GIO 的 D-Bus，在 GTK 的主循环上；systemd 和 elogind 都有，Flatpak 里要
`--system-talk-name=org.freedesktop.login1`），macOS 上是 `NSWorkspace` 通知中心的
`NSWorkspaceDidWakeNotification`，Windows 上是电源管理的 `PowerRegisterSuspendResumeNotification` 回调里的
`PBT_APMRESUMEAUTOMATIC`（每次醒来都有；用户唤醒的之后还有 `PBT_APMRESUMESUSPEND`，不算）。都只是调 `resume`；听不到（没有系统总线、没有 logind）时还有引擎自己发现。
`catmail watch` 只靠后者。常驻之后这是最容易出问题的一处：

- Linux、macOS 上 `Instant` 和 tokio 的定时器不计睡眠时间，醒来后下一次完整同步最多还要再等 15 分钟；
  发件箱等重试的定时器同样晚到。
- 后台任务醒来后接着用 IDLE 那条连接，它多半已经断了，要等超时或 keepalive 才发现。

`Engine::resume` 只记下醒来的时刻（`woke`），哪些东西过时由各处用到时比较（`Engine::since_woke`）：
睡前做的事都记着自己从什么时候开始，早于这个时刻的不再算数。比"醒来就清空"更准：清空只管当下，
跨过这一刻、醒来后才做完的事会把过时的结果再记回去。

- **连接**：每条连接记着它建立的时刻（`Session::opened`）。要在一条连接上做事时（`on_session`，
  连接池和后台任务都经过它）换掉睡前建立的，不论它来自池里、是醒来时正被前台操作用着又放回去的，还是
  后台任务手上的。池里连接的 keepalive 定时器按 `Instant` 算，单靠它看不出睡过。
- **同步时间**（`synced`、`folder_synced`）：记下时带上这次同步开始的时刻，开始于睡前的不记，睡前记下
  的读出时当作没有。按不计睡眠的时钟算出的"刚同步过"不说明什么；睡前开始、连接撑过睡眠做完的同步，
  看到的也可能是睡前的服务器。于是完整同步到期，打开文件夹时也会同步（见
  [同步 / 打开的文件夹](sync.md#打开的文件夹)）。
- **叫醒后台任务**（每账户的 `resume` 信号，与 `wake` 分开）：信号只叫它马上看一眼，取舍仍按上面的比较，
  多叫一次不会多做。IDLE 中的连接若是睡前建立的就不发 DONE，直接丢掉（DONE 的答复可能永远不来），
  醒来后建立的接着 IDLE；等待（轮询、重试间隔）中的立即醒来。一步正在进行时信号留到它下次等待：
  那一步要么在醒来后做完（中途连接断了就在新连接上接着做），要么等超时失败。
- 最后唤醒发件箱，它按墙上时钟重新算哪些到期。

从真正醒来到 `resume` 被调用之间开始的事，会被当成睡前的重做一次：引擎只能从这个调用知道什么时候醒的。

"登录被拒绝"的账户收到信号也不理会，照旧等它的间隔（每次重试都是一次失败的登录，见
[同步 / 后台同步](sync.md#后台同步与-idle)）。超出下载限额的账户不同，醒来就去试：它的一小时等待由 tokio
的定时器计，没算上睡着的时间。

醒来时网络常常还没连上（DNS 解析失败），要再过几秒才好。连不上服务器时，醒来后的失败先从 2 秒起
翻倍重试，到平常的第一次间隔（30 秒）为止，即 2、4、8、16 秒，之后照常从 30 秒起翻倍；睡前的失败不计入，
它们说明不了醒来后的网络。成功一次就回到平常的间隔，之后的失败照旧等。只在引擎里，三个平台相同，
不用新依赖。

- 计数在 `Engine::report` 里，和账户状态的失败次数记在一起，每个服务器（同步的 IMAP、每个身份的 SMTP）
  各一份，`report` 返回两者（`Failures`），等多久由 `Failures::retry_in` 统一算：后台同步
  （`SyncSchedule::retry_after_wake`）和发件箱连不上服务器时（`send.rs`）都用它。醒没醒过与连接、同步
  时间一样，用 `since_woke` 比较上次记录的时刻。不改 `ServerProblem::failures`：那是前端显示的。
- 只管连不上服务器：发件箱里某一封连上之后的暂时失败按它自己的尝试次数退避，与睡眠无关。**登录被拒绝**
  算连上了服务器，结束快速重试：网络已经好了，再快速重试只会多几次被拒的登录，服务器累计几次就锁定账户
  （IMAP 照旧等 `full_sync`，SMTP 照常从 30 秒起）。
- 快速重试的间隔也不超过最长间隔（`full_sync` / 30 分钟），即使它比平常的第一次间隔还短。

- 没有监听网络变化（NetworkManager、`nw_path_monitor`、`INetworkListManager`）：每个平台各写一份，
  Linux 上还不一定有 NetworkManager；网络连上了也不等于服务器连得上，失败了仍要重试。头 30 秒里多试
  几次的代价只是几次很快失败的连接。
- `MailClient::resume` 记一条日志（"the frontend says the computer woke"），引擎自己发现睡眠时记的是
  "the computer slept"：从日志能看出唤醒是谁、在哪一刻处理的。

### 引擎自己发现睡眠

`catmail watch` 和以后的前端不必各自监听系统唤醒：引擎在它存在期间另起一个任务（`sleep.rs`），
每 30 秒比较墙上时钟和 `Instant` 各走了多少。Linux、macOS 上前者计入睡眠、后者不计，
墙上时钟多走了 60 秒以上就算睡过，调用同一个 `Engine::resume`。

- 记下的醒来时刻是发现的那一刻，最多晚 30 秒（tokio 的定时器也不计睡眠，醒来后接着走完剩下的间隔），
  这中间开始的事重做一次：偏保守，不会出错。前端若能在醒来那一刻调 `resume`，就不必等这 30 秒。
  上次检查之后已经有人调用过 `resume`，任务就不再调用：再调用一次会把醒来时刻往后挪，丢掉这之间新开的
  连接、作废这之间的同步，再来一遍。
- 墙上时钟本身会跳：校时、用户往前调时间都会误报，代价是换一次连接、完整同步一次。60 秒的阈值远大于
  漂移和通常的校时；更短的睡眠发现不了，连接多半撑得过，定时器也只晚这么多。墙上时钟往回调不算。
- 不用计入睡眠的时钟（`CLOCK_BOOTTIME`、`mach_continuous_time`）：有了 `resume` 的比较，过时的同步时间
  和连接都已处理，与时钟计不计睡眠无关；tokio 的定时器和卡在死连接上的 IDLE 也要靠外部信号打断。
- Windows 上 `Instant` 可能计入睡眠，那样两边走得一样，发现不了；Windows 的 GUI 靠收到系统唤醒时
  `resume`（见上）。
- 不论前端开没开后台同步、发信都起这个任务：连接池里的连接同样会睡过期，`resume` 的作用在引擎，不在
  某个后台任务。代价只是每 30 秒一次定时器。

## 新邮件

通知要知道哪些是"新到的"邮件，这由引擎判断（规则在引擎，措辞在前端）：
`Event::NewMail { account, messages }`，同步拉取新邮件的每一批提交之后、紧跟那一批的
`MessagesChanged` 发出（`sync::fetch_new`；哪些行算新邮件由 `Messages::new_mail` 在同一个事务里挑出）。

- 只算同一 UIDVALIDITY 下、UID 不小于同步前游标里 UIDNEXT 的邮件，也就是新到达的，不算补拉的旧邮件。
  首次同步、UIDVALIDITY 改变、同步中断后没有游标时都不算，重建数据库后的全量同步不会弹出几千条通知。
- 只算这次新插入的行：Gmail 上被别的客户端从已删除移回收件箱的邮件在"所有邮件"里有新 UID，但它的行
  是移过来的，不算。同步中断后重来时已经存下的行不再插入，同一封不会报两次。
- 只算 INBOX；Gmail 上是"所有邮件"里带 INBOX 标签的（见[位置与标签](labels.md)）。
- 只算未读的：在别的设备上已经读过的不提醒。
- 已知的误报：服务器不给 COPYUID 时，本地移进 INBOX 的未读邮件回放后行被删掉、由同步重新拉取
  （见[操作队列 / 回放](op-queue.md#回放)），会被当成新邮件。支持 MOVE 的服务器几乎都给 COPYUID。

`catmail watch` 为它打印一行"N new messages"（`--json` 是 `new_mail` 事件，带邮件 id）。

### 系统通知

GUI 的 `system/new_mail/` 在引擎打开时于应用根作用域内订阅新邮件事件，无论主窗口是否打开都持续监听。通知的聚合等待、文案拼装、标签（tag）生成以及点击后的跳转目标，全部由平台无关的 `catmail_frontend::new_mail`（`Arrivals`、`notifications`、`Target`）计算；其中 1 秒聚合与发送前重读的流程在各平台间共用（`new_mail/mod.rs`）。macOS 和 Windows 直接调用 nsh 的 `show_notification`（在 `run_app` 下属于应用根，常驻时依然有效）；Linux 则使用 GLib 的 `GNotification`（`linux.rs`），原因见下文 Linux 小节。

- **聚合等待 1 秒**（`GATHER`，使用 nsh 的 `timer`）：一次同步会分批提交、每批发出一个 `NewMail`，唤醒后多个账户也会同时同步；如果不攒一下，一阵新邮件到达会连续弹出多条通知。同一个 tag 的新通知会替换掉前一条。
- **主窗口在前台时照样发送通知**：无论主窗口当前是否打开或处于前台，新邮件到达都会弹出系统通知。
- **发送前重读校验**：等待结束时通过 `MailClient::unread_in_inbox` 单次查询各账户中仍未读且仍在 INBOX（Gmail：仍带 INBOX 标签）的邮件，条件与 `Messages::new_mail` 完全一致（`UNREAD_IN_INBOX`）。在这 1 秒内已在其他设备上读过或移走的邮件，不会再弹出提醒。
- **文案与转义**：3 封以内逐封通知（标题为发件人，正文为主题），超过 3 封合并为一条 `N new messages`（正文列出不重复的发件人）。`Notice` 的标题与正文均为纯文本；仅当目标通知服务会把正文当作富文本标记（markup）解析时才进行转义（见下文 Linux 一节），确保邮件原文里的 `<b>`、`<a href>`、`&` 按字面显示。
- **设置开关**：Settings › General 中的“Notify about new mail”默认开启；关闭时即使攒够也不重读、不发送。

**点击跳转**：每条通知的 id 就是它的 tag（`Target`：`new-mail/账户/邮件`、`new-mail/账户`，跨账户合并通知则是 `new-mail`）。应用根从启动起就持续等待 nsh 交来的点击事件（`next_notification_press`，点击通知冷启动应用时，该点击会由 nsh 保留到此时才发出）：先询问平台工具包是否认领（macOS 的更新提醒归它处理），其余交给 `main.rs` 注册的 `Parts::notification_pressed`（即 `new_mail::pressed`）；Linux 端的点击则直接通过 GLib action 路由到同一处理函数。tag 随后解析为 `Destination::Inbox { account, message }` 并交给 `shell::show_at`：

- 若主窗口已打开则直接切过去；若主窗口关着，则记下目标并打开主窗口，等邮箱视图读完文件夹后再跳转（由邮箱模型按文件夹列表判定哪个是 INBOX，与默认收件箱一致）。
- 若刚到达的邮件还没出现在已加载的列表中，列表会记住要揭示的那一封（`list::Reveal`）并在读到时自动选中；只有点击后发起的那轮读取依然找不到它时才放弃，仅停在 INBOX；若这期间用户自己选中了别的邮件，以用户的选择为准。
- 即使当前正显示合并收件箱（All Inboxes），点击通知仍跳转至对应账户自己的 Inbox，因为合并列表里较早的新邮件可能还没加载进第一页。在 macOS 上，非新邮件的 id 可能是应用更新提醒（`update`，见[打包](packaging.md#macos磁盘映像)的“自动更新”）。

**macOS**：nsh 的通知，即 UserNotifications（`UNUserNotificationCenter`）。`run_app` 在应用完成启动之前把 nsh
设成通知中心的 delegate，点击通知启动应用时那次点击也收得到；应用在前台时照样显示横幅和声音。根在引擎打开时请求
授权（`request_notification_permission`），只在第一次弹出询问；用户在系统设置里关掉了就什么也不显示，日志记一行。
正文是纯文本，不转义。通知中心只能在 bundle 里用：在 bundle 外（`cargo run`）nsh 答"unavailable"，不订阅、不发。
以前应用自己做 delegate（`objc2-user-notifications`），因为 nsh 的通知挂在视图上、常驻时没有视图；`run_app` 的根
一直在，这个理由没了，自己的那份就删了。

**Windows**：nsh 的 toast（WinRT 的 `ToastNotificationManager`）。应用没有打包，Windows 只按为当前用户登记的东西认它，
nsh 在第一次用到通知时写一遍（可执行文件可能挪过）：`HKCU\Software\Classes\AppUserModelId\net.yangkx.catmail` 里
toast 上显示的名字、图标（`IconUri`）和听点击的 COM 类，那个类的 `LocalServer32` 是
`"catmail-gui.exe" -ToastActivated`：应用退出后点 toast，Windows 用它启动应用，这样的启动照常开主窗口，点击再转过去。
应用在跑时 COM 把点击交给它自己（nsh 在 UI 线程上注册了这个类），nsh 先把窗口拿到前台。进程的 AppUserModelID 也是
app id。用户在设置 › 系统 › 通知里关掉了就什么也不显示（权限是"denied"），不另外问；Windows 没有询问。

图标是 nsh 的 `AppOptions::icon`，一个 `.ico` 文件，窗口（标题栏、任务栏、Alt+Tab）和 toast 都用它：可执行文件
没有自己的图标资源。外壳在 `run_app` 之前交给它：`catmail_frontend::system::app_icon` 把应用图标（亮色版）用
resvg 画成 16 到 96 像素的 PNG，用 `image` 的 ICO 编码器装进一个 `.ico`（PNG 原样放进去，Vista 起 Windows 认），
写在设置文件旁边（`app-icon.ico`），内容没变就不重写。

**Linux**：GLib 的 `GNotification`，经 nsh 建的 `gtk::Application` 在 GTK 的线程上发出（`category` 是
`email.arrived`）。不用 nsh 的：它直接调 `org.freedesktop.Notifications`，不走 portal，Flatpak 里要另开
`--talk-name`，GNOME Shell 和 portal 的点击（`ActivateAction`）也回不到应用。没有沙箱时 GLib 走
`org.freedesktop.Notifications`，点击回来是应用的 `open-mail` action，带着通知的 tag。

正文要不要转义看 GLib 走哪条路。GLib 在第一条通知时选一次，依次是：沙箱里（Flatpak、`GIO_USE_PORTALS=1`）
走 portal，它的 `body` 是纯文本；总线上有人占着 `org.gtk.Notifications`（GNOME Shell）就走它，正文照原样显示；
否则走 `org.freedesktop.Notifications`，GLib 把正文原样交给通知服务，服务有 `body-markup` 能力时按标记读。
`linux.rs` 在第一条通知前照这个顺序问一次（`NameHasOwner`、`GetCapabilities`，异步，不卡 GTK 的线程），记住
结果，只在最后一种情况下用 `glib::markup_escape_text` 转义；问的时候要发的通知排队，按原来的顺序发。问不到
能力时按会读标记处理，转义。否则 GNOME 上和 Flatpak 里 `Q&A <draft>` 会显示成 `Q&amp;A &lt;draft&gt;`（#331）。
设了 `GNOTIFICATION_BACKEND=freedesktop` 时 GLib 先试它、它总是可用，所以跳过前两步、只问能力；设成 `portal`、
`gtk` 结果不变（都不读标记，不可用时 GLib 照常按顺序选）。不发 Snap，GLib 的 Snap 分支不照抄。

在 Flatpak 里 GLib 改走 Notification portal，在 GNOME Shell 上改走 GNOME 自己的接口：点击不再回到进程里，而是由
portal（xdg-desktop-portal-gtk）或 GNOME Shell 对总线名 `net.yangkx.catmail` 调用
`org.freedesktop.Application.ActivateAction`（GLib 的 portal 后端不听 `ActionInvoked`）。应用是 `NON_UNIQUE`
（单实例靠 socket），GApplication 照样在对象路径上导出这个接口和 action，只是不占名字；所以 `shell/gtk.rs` 在
nsh 的 GTK 应用跑起来后自己占用 app id（`DO_NOT_QUEUE`），不改变单实例的做法。另一个数据目录的实例先占了时，这个实例的
通知点击会到那一个，它找不到邮件、只打开自己的窗口。

## 托盘

托盘是 nsh 的（`set_tray`），在应用的根里设置：GUI 的 `system/tray/` 在引擎打开时由根启动（`Parts::engine_opened_in_app`），
挂在根那个看不见的宿主窗口上，有窗口时、常驻时都在，直到应用退出。不依赖 UI 库的部分在 `catmail_frontend::system::tray`：
菜单（`MENU`、`Command`）和托盘在各平台的样子（`Panel::look`：图标的 SVG、旁边的文字、提示文字；`badged` 画角标，
模板图在 `crates/catmail-frontend/assets/app-icon/catmail-menu-bar.svg`）。两种样子在每个平台上都有单测。

- **未读计数**：由 `MailClient::count_unread_in_inboxes` 在单次查询中把各账户 INBOX（Gmail：INBOX 标签）的 `unread_count` 相加。凡是侧栏需要重读的事件（`Refresh::after(..).sidebar`：邮件、文件夹、账户变化或事件队列溢出）都会触发重新统计。请求通过 `Coalesce` 合并，同一时刻只运行一次查询；如果统计途中又收到新请求，就在本次结束后再补查一次。结果保存在 signal 中，仅当总数确实变化时才重绘托盘图标；首次统计完成后才显示托盘。由于 nsh 不告诉应用当前桌面是否支持托盘，应用总是维持计数——单次数据库读取开销可以忽略不计。
- **图标**：单色的模板图（信封和猫爪），nsh 按面板的颜色涂：macOS 由系统按菜单栏着色，Windows 按任务栏的亮暗
  （设置 › 个性化 › 颜色的"Windows 模式"）涂白或黑、变了再涂，Linux 按 portal 的 `color-scheme` 涂白或黑。都跟桌面
  的外观，不跟应用的。
  - macOS：未读数是状态栏项的标题，写在图标右边；同一个数也作 Dock 图标的角标（nsh 的 `set_badge`，Mail.app 的做法；
    写的是整数，不截成"99+"）。`set_badge` 在 Linux、Windows 上会设启动器和任务栏的角标，那里数字已经在托盘图标上，
    不调。
  - Linux、Windows：未读数挖空在图标右上角的圆角角标里（`badged`），超过 99 写"99+"，没有未读就是模板图本身。
    Windows 的通知区域不显示图标旁的文字，Linux 上只有认 `XAyatanaLabel` 的面板（GNOME 的 AppIndicator 扩展、
    Unity、MATE、Budgie）显示，KDE、Waybar 等只显示图标，所以数字放在图标上；不再另设标题，否则 GNOME 上会出现
    两次。有角标时信封缩小到左下角，角标周围挖一圈空隙，16 像素下个位数还认得出。
  - 数字是自己的路径（0–9 和"+"，笔画描边），不是 `<text>`：nsh 用系统字体画 SVG 里的文字，`sans-serif` 可能指向
    没装的字体（Ubuntu 上就是），角标就是空的。
  - Linux 上 portal 的 `color-scheme` 变了，或启动时它的回复晚于第一次设托盘（登录自启动时常见），nsh 自己按新的
    亮暗重涂模板（longbridge/nsh#3685），外壳不用再设一次。
- **提示文字**：macOS 是"N unread messages"；Linux、Windows 前面再加一行应用名，那里只有图标，看不出是哪个应用。
- **点击图标**打开主窗口（macOS 上打开菜单，状态栏项都是这样）；**菜单**："Open catmail"、"New message"、"Sync now"、
  "Quit"。都在根里直接执行（`shell::chose`），不再经主线程转一次：
  - 打开：`app::show`，与点击通知、再次启动相同。Linux 上 nsh 收下面板给的 XDG 激活令牌，下一次激活窗口时用，主窗口
    因此在 Wayland 上拿得到焦点。
  - 写邮件：主窗口开着就在它里面写（与 Ctrl N 相同，用当前账户）；关着就记下，打开主窗口，新的邮箱读完文件夹
    后再写。
  - 同步：`MailClient::sync_now`，不论主窗口开着与否，与 Sync 按钮相同（见[同步 / 后台同步](sync.md#后台同步与-idle)）。
  - Quit：`app::quit`，与 Ctrl Q 相同，退出原因 `tray`。
- **退出**：图标随根的宿主窗口一起拿掉，nsh 退出时先关这个窗口再结束循环。以前自己的 Windows 实现要在进程结束前
  自己拿掉，否则图标要等鼠标划过才消失。
- **Linux** 是 nsh 自己用 GIO 在会话总线上实现的 StatusNotifierItem 和 dbusmenu，面板晚启动或重启都会重新注册。
  KDE、装了 AppIndicator 扩展的 GNOME、Waybar 等都显示它；没有 StatusNotifierWatcher（GNOME 没装扩展）就不显示，
  靠再次启动唤起。Flatpak 里用连接的唯一名注册，见[打包](packaging.md#图形界面flatpak)。
- **Windows** 是 nsh 的 `Shell_NotifyIconW`（`NOTIFYICON_VERSION_4`），挂在根的宿主窗口上：单击、回车、空格打开
  主窗口，右键、Shift+F10 弹出菜单；Explorer 重启后图标重新加上；缩放变了重画。⚠️ 以前自己的实现在单击的当下就
  拿前台，nsh 等命令转到根里再拿，可能已经没有拿前台的权利；"Open catmail" 也不再是粗体。要在真机上确认。

**为什么换成 nsh 的**：以前不用它，因为它挂在某个视图的窗口上，常驻时没有视图；`run_app` 下根一直在，这个理由
没了。换过来以后三个平台各自的托盘实现（ksni、AppKit 的 `NSStatusItem`、Win32 的通知区域，一千多行，大半是
`unsafe`）都删掉了，彩色的带角标图标换成单色的模板图（用户接受），菜单的命令直接在根里执行。考虑过三种显示未读数
的办法：都学 macOS 只写在图标旁边（Windows、KDE、Waybar 上就看不到数字）、只在有未读时换成带点的图标（看不到
几封），和现在的按平台分开：macOS 写在旁边，别处挖在图标上，每个面板上都看得到数字。

## 退出

退出由外壳一处决定（`shell/app.rs` 的 `quit`；Ctrl Q、托盘的 Quit、macOS 应用菜单和 Dock 的 Quit、注销、Sparkle
安装更新、Flatpak 更新后的重启、SIGINT 和 SIGHUP 都调用它）。外壳跑在 nsh 的 `run_app` 上，平台的退出请求经
`on_quit_request` 交给应用：

- 记下退出原因，让每个写信窗口走关闭流程、存下最后的输入（`OpenComposers::close_all`）。全部关掉了就关掉主窗口、
  停掉 MCP 服务、关引擎（见下），最后调 nsh 的 `quit()` 结束 `run_app`；有一个关不了（地址要改、保存或附件失败）
  就取消退出，那个窗口留下，记 `quit called off`。平台问的退出用 `cancel_quit_request` 答不退出，注销也就
  取消了；外壳设了 `QuitRequestOptions::system`，注销、关机也先问应用：macOS（longbridge/nsh#2050）、Windows
  （`WM_QUERYENDSESSION` 先答不结束，挂上阻止的理由，#3682）、Linux（会话管理器问应用时 GTK 的 `query-end`，先拿
  注销的 inhibitor，#3746）。没回答的请求 110 秒后算取消。
- 退出途中最后一个窗口关掉时，`Quit::last_window_gone` 看到正在退出，不会进入常驻。
- 主窗口开不了，又没有别的窗口时，以 `no_window` 退出，不常驻：nsh 只在不是桌面平台、或者应用没有开窗口的权限时
  开不了窗口，两样都不会变，常驻也没有窗口可以再打开。
- 写信窗口只回答"关不关得了"，不知道退出：起初退出状态放在写信窗口模块里，由最后一个关掉的写信窗口让应用退出，
  退出的决定分在两处，以后加入口（托盘）或退出前的确认都得改两边。
- 收尾时记一行 `quitting reason=…`（`QuitReason`：`shortcut`、`tray`、`signal`、`last_window_closed`、
  `engine_failed`、`no_window`、`update`、`restore`；没记原因的是平台自己的退出，记 `platform`），以前日志只是停住，分不清正常退出和
  进程被杀、崩溃。
- 恢复备份之后的重启（`shell::restart_restored`，原因 `restore`）也走这条退出路径，只是最后不调 `quit()` 而调 nsh 的
  `desktop::restart()`：本进程退出后用原来的参数再启动。Flatpak 里沙箱随进程结束，它起的进程也跟着没了，所以和
  更新的重启一样经 portal 的 `Spawn`（`quit_then` 给的那一步）。重启后的引擎刚换入了备份（`MailClient::restored`）
  时一定开窗口，不管原来的参数是不是 `--background`。见[备份与恢复](backup.md#前端)。
- 引擎在 `quit()` 之前关完：Windows 上 `run_app` 结束时直接结束进程，之后的代码不会跑。不能指望最后一个
  `MailClient` 句柄被 drop（视图、全局、等结果的任务都可能拿着）。外壳从 `engine.rs` 取出引擎并调
  `MailClient::shut_down`：不管谁还拿着句柄，引擎都关闭，记 `engine closed`；runtime 是自建的，进行中的工作随之
  停下，它们的调用得到 `Error::Closed`。然后等 `MailClient::closed()`，最多 2 秒（`ENGINE_CLOSING`；
  平时不到 1 ms），到时间记 `the engine didn't close in time` 直接退出：引擎里一次卡住的写入不能让进程退不出去，
  会话结束时系统等的就是它。数据库留下的样子同进程被杀一样，下次打开时 SQLite 自己恢复。GPUI 版同样有上限，是
  GPUI 给退出回调的 `SHUTDOWN_TIMEOUT`。停 MCP 服务（可能要等进行中的请求）和等引擎都放在单独的线程上
  （`shell::shut_down`），不占引擎线程，窗口最后几轮照常处理。
- 平台不问应用就结束它时（Linux 的 SIGTERM、没有会话管理器问应用的注销，Windows 上用户在系统的阻止界面选了
  仍然注销、`WM_ENDSESSION`），nsh 直接关掉窗口、结束运行，应用只在 `on_app_quit` 里听到：外壳在那里同步关引擎、等它
  （`finish`，和正常退出共用 `shut_down`，同样最多 2 秒；`run_app` 返回后再兜一次，已经关了就什么也不做）。⚠️ 写信窗口这时来不及存最后的
  输入。Windows 和 Linux 的会话结束起初也是这样（longbridge/nsh#3669，由 #3682、#3746 修好）。
- SIGHUP、SIGINT 走 `quit`，写信窗口先存好再退出；第二个信号不再等写信窗口，直接调 nsh 的 `quit()`，`quit_then`
  给的那一步也不跑。Linux 上用 GLib
  的 unix 信号源，在 nsh 的 GTK 应用跑起来后装在主循环上；SIGTERM 是 nsh 的（见上）。macOS 上用 `ctrlc` 在它自己的
  线程上等（SIGINT、SIGTERM、SIGHUP），再交给应用。主循环不是 tokio，用不了 `tokio::signal`。

## 更新（Flatpak）

macOS 由 Sparkle 更新（见[打包](packaging.md)）。Linux 的 Flatpak 从 catmail 自己的仓库更新，应用里经 Flatpak
portal（`org.freedesktop.portal.Flatpak`，flatpak 1.5 起，每个 Flatpak 应用都能调，不用加权限）：

- **监视器**（frontend 的 `system::update`）：启动时就起，引擎没打开也起，只在 Flatpak 里。一个线程上用 zbus 建
  `UpdateMonitor`，一直留到进程结束；portal 离开总线（崩溃、重启）时，过一分钟再建一个（调用会把它重新拉起来）。
  建不起来（太老的 flatpak、不在 Flatpak 的进程）就不再试，记一行日志。
  - portal 自己定检查时间：每半小时查一次 remote（`--poll-timeout`），第一次在第一个监视器建好半小时后，计量网络
    上跳过。没有"立即检查"：新建一个监视器也不会提前查，所以应用不提供"检查更新"的入口。
  - `UpdateAvailable` 带三个提交：正在跑的、装着的（重启后跑的）、仓库里的。仓库的和装着的不同就是有新版本；只有装着的
    和正在跑的不同，就是已经在后台装好了（软件中心自动更新的），只差重启。
  - **`Update()` 信号与权限失败**：调用 `Update()` 后立即返回，后续进展通过 `Progress` 信号报告（进行中带操作序号与百分比、无更新、已装好或失败）。首次更新时 portal 会弹出自带的确认框询问是否允许应用自更新并记住选择：用户拒绝后以后均报 `AccessDenied`；新版本申请了更多权限则报 `NotSupported`。如果系统根本弹不出这个确认框也会失败——因为 `flatpak-portal` 不读取 `portals.conf`，只在自身安装前缀的 `share/xdg-desktop-portal/portals` 目录里按 `XDG_CURRENT_DESKTOP` 查找 `Access` 后端（找不到时随便选一个）：一个后端都没有会报 `NotSupported`，选中的后端依赖未运行的桌面组件（如 GNOME 后端要求 GNOME Shell）则会报 `ServiceUnknown`。遇到以上几类错误说明只能通过软件中心或 `flatpak update` 更新，界面会隐藏“更新”按钮；其余临时错误允许重试，Toast 提示直接显示 portal 的说明（剥掉 GLib 拼接在前面的 D-Bus 错误前缀）。
  - 系统级安装也不用输密码：flatpak 的 polkit 规则 `org.freedesktop.Flatpak.app-update` 对当前活动会话直接放行
    （提交签了名）。
  - 状态是 `Update`：有新版本、更新中（百分比）、可以重启（`Ready`：已装好）、失败（软件中心才行、不被允许、其他）。`Tracker` 把 portal
    的信号变成它；有没有按钮、按钮上写什么（`Update::button`）、通知说什么（`Update::notice`）也在 frontend。这些
    和平台无关，单测覆盖；portal 的那一层用测试自己的总线上的假 portal 测（发现、安装、失败、portal
    重启后重建监视器、`Spawn` 的参数）。
- **提示**（`catmail-gui`）：
  - 主窗口侧栏底部那一行的最后：有新版本时一个"Install update"按钮；更新中换成转圈和"Updating 40%"，点不了；装好后是
    "Restart to update"。失败时弹一个 toast 说为什么。不另开对话框或横幅：更新不急，侧栏底部本来就是放全局状态的
    地方（连接问题也在那里）。
  - 主窗口没开（常驻、只开着写信窗口）时，有新版本或已装好各发一条系统通知（GLib 的，和新邮件的一样），点了打开主
    窗口。开始安装、失败或没有更新时撤掉。
  - 通知和按钮都不写版本号：portal 只给提交，沙箱里读不到 AppStream 数据。
- **重启**：按"Restart to update"走正常的退出路径（`shell::quit_then`，原因 `update`）：写信窗口先存好，有一个关不了
  就和别的退出一样取消，更新留着，按钮还在。能退出时，应用停止应答后来的启动，等引擎关闭之后（`shell::shut_down` 最后
  跑 `quit_then` 给的那一步；退出取消、第二个信号或平台直接结束应用时丢掉它）才调 portal 的 `Spawn`，带 `FLATPAK_SPAWN_FLAGS_LATEST_VERSION`，起 `catmail-gui`，带上应用读的环境变量（`CATMAIL_*`、
  `RUST_LOG`），这样数据目录、设置和日志都和原来一样。新进程是 portal 的子进程，不随旧的结束；它连上实例套接字时
  旧进程答"正在退出"，就等旧进程放开数据目录再接手（[单实例与唤起](#单实例与唤起)）。`Spawn` 失败时应用照样退出，
  记一行 error：这时已经停止应答，没法再回到运行状态。
  - 重启总是从主窗口按的，所以新实例打开窗口，不带 `--background`。

## 更新（Windows）

Windows 版由 Velopack 的 `Setup.exe` 按用户装在 `%LocalAppData%\catmail`：`Update.exe` 在根目录，跑的版本在
`current\`，下载的包在 `packages\`。应用经 Velopack 的 crate（frontend 的 `system::update`，`windows.rs`）发现和
下载更新，`Update.exe` 在应用退出后替换 `current\` 再把它起来。更新源怎么签名见[打包](packaging.md#windows)。
不是这样装的（`cargo run`、直接跑解压出来的 exe）就没有更新，什么都不做。

- **启动时**（`main` 最前面，`launching`）：`Update.exe` 安装、更新、卸载时都用一个参数起应用，Velopack 的
  `VelopackApp` 在这里做完那一步就结束进程。它默认还会在这时安装已经下载好的更新并重启，这里关掉了：
  这一步在单实例之前，而 `Update.exe` 安装前会结束安装目录里所有在跑的进程，另一个开着写信窗口的实例也
  一样。改成在确认是唯一的实例之后、引擎打开之前再装（`install_downloaded`）：有下载好的就交给 `Update.exe`，带上
  这次启动的参数（登录时的 `--background`），这次启动到此结束。`Update.exe` 起来的那次（`on_restarted`）不再
  试，装失败了不会一直重来。钩子进程在打开日志文件之前就结束，所以带 `--veloapp-` 参数时先打开文件
  （见[日志](logging.md#更新)）。
- **别的实例**：单实例是按数据目录的，另一个数据目录（`CATMAIL_DATA_DIR`）的应用也从同一个安装目录跑，
  `Update.exe` 会不问就结束它，写信窗口来不及存。所以安装前先看有没有别的进程跑着 `current\` 里的程序（Tool Help
  列进程，问每个的可执行文件；问不了的不是这个用户的）：有的话启动时不装，"Restart to update"也不退出，弹一个
  toast 让用户先退出另一个；交给 `Update.exe` 之前再看一次（退出期间可能又起了一个）。列不出进程时也当作有。
  - 留下的空档：最后一次检查之后，`Update.exe` 还要解压新版本、跑旧版本的 `--veloapp-obsolete` 钩子，才结束
    进程（几秒，最多十几秒）。这期间刚启动的另一个数据目录的应用仍会被结束。它才起来几秒，没有写了一半的信；
    同步按批提交、游标最后写，发件箱在 DATA 的最后一个点之前就记下 `unknown`，被结束不丢东西、不重发。同一个
    数据目录的再次启动这时在等旧实例放开数据目录，什么都没打开。开第二个数据目录本来就要自己设
    `CATMAIL_DATA_DIR`（快捷方式、开机启动、toast 起的都是默认的），所以不为这几秒加安装级的锁：Velopack 下载时
    也拿它的锁，借来用会让下载期间打不开应用；自己的标记会在 `Update.exe` 失败时残留，新的启动也只能放弃。
- **检查**：一个线程（Velopack 的调用都是阻塞的），启动一分钟后读一次更新源，之后每六小时一次。读不到只记
  日志，下次再试，不是用户要处理的事。没有"检查更新"的入口，和 Flatpak 一样。找到过、还没下载的版本，下次检查
  时更新源里没有了（撤回了），按钮也去掉；已经下载的照旧"可以重启"。更新源只留最新的四个版本，Velopack
  打补丁用的完整包（已装的，或下载好的）不在里面时去掉增量包，下载完整包：Velopack 套用所有比它新的增量包，不核对
  增量链是不是从它开始的（见[打包](packaging.md#安装包和更新源update-windows-feedsh)）。
- **状态**还是 `Update`：更新源里有新版本是"有新版本"；按"Install update"后下载，进度（增量包时由 Velopack
  折算）是"更新中"；下载完是"可以重启"（`Ready`，通知写"Update ready"），下次启动或"Restart to update"时安装。
  启动时 `packages\` 里已经有更新的完整包（上次下载了没装），直接是"可以重启"。下载或校验失败是"失败"，可以再点。
  同一个状态可能说好几遍（每次检查、每读一块），`Watched` 只把变了的交给界面。
- **提示**和 Flatpak 的一样：侧栏底部的按钮；主窗口没开时一条 toast（nsh 的，和新邮件的一样，从应用的根发），
  点了打开主窗口。提醒从订阅时已有的状态开始：监视线程先起，可能已经说过"可以重启"，之后不会再说一遍。
- **重启**：同样走 `shell::quit_then`（原因 `update`），写信窗口都存好、引擎关闭之后，才让 `Update.exe` 等这个
  进程退出、安装、再起新版本（`wait_exit_then_apply_updates`，不带 `--background`）。新进程连上实例套接字时
  旧进程已经不应答，等它放开数据目录再接手。
- **卸载**（Velopack 卸载钩子，超时 30 秒）：依次清理开机启动项 `Run` 及对应的 `StartupApproved` 标记（应用内手动关闭开关时特意保留该标记，因为系统设置里关掉后只能去系统设置重开）、nsh 为 toast 登记的 AUMID 及其指向的 COM 类（必须校验 CLSID 格式再删，避免空值或异常值误指向整个 `CLSID` 键；⚠️ 此处照 nsh 注册表写法手动清理，因为 nsh 的 `--nsh-unregister` 只在 `run_app` 启动时生效，见 longbridge/nsh#3714 与 `crates/catmail-gui/ROADMAP.md`），以及 `%LOCALAPPDATA%\net.yangkx.catmail\WebView2` 下的网页视图缓存（上层目录被 nsh 视为应用数据，nsh 自己的卸载器也会保留）。邮件库、设置与密钥环密码均保留（与 macOS 拖进废纸篓、`flatpak uninstall` 一致），安装目录和开始菜单快捷方式由 Velopack 移除。
- 测试：更新源的签名、下载和进度在所有平台上对着本地 HTTP 服务器测（`feed.rs`）；Velopack 那一层在 Windows
  上对着测试自己目录里的假安装测（检查、下载、校验失败、下次启动认出下载好的）。`Update.exe` 真正安装和
  重启要在 Windows 上实测。

## 开机启动

启动时开不开窗口由外壳在应用的根启动、主线程的部分装好后决定（`shell/app.rs` 的 `launched`；macOS 上登录启动
按 `applicationDidFinishLaunching` 时的 Apple Event 判断），规则是纯函数 `catmail_frontend::system::resident::at_launch`：启动要求不开窗口
（`catmail-gui --background`，或者是登录时的启动），开着"关闭窗口后保持运行"，引擎也没打开失败，就不开窗口，
直接常驻，同最后一个窗口关掉之后一样；否则照常开主窗口。关着"保持运行"时关窗就退出，从不开窗口的启动会什么也
留不下，所以照常开窗口。引擎打开失败要有窗口说明原因：启动时已知就开窗口；失败时没有窗口（不开窗口的启动，或引擎打开期间
窗口被关掉了）就开一个，关掉它应用就退出（`Quit::last_window_gone`，记 `engine_failed`）。

"开机时启动"（Settings › General 的 "Open at login"）在系统那里，不进 `settings.json`：用户也能在系统设置里改，
所以每次打开设置时读系统的状态（`catmail_frontend::system::autostart`；Flatpak 里读不到，见下）。只在能用的地方显示这个开关（`available`）。

- **macOS**：`SMAppService.mainApp`（macOS 13 起），出现在系统设置 › 通用 › 登录项的"登录时打开"里，带应用的
  名字和图标。打开开关时 `register`，关掉时 `unregister`，在另一个线程上调（是对系统的阻塞调用，打开时系统还会
  通知用户加了登录项）；之后按系统的状态显示开关。系统答复之前开关不接受按动：结果说不准（可能要批准），
  两次改动同时在两个线程上做又可能先后颠倒（先 unregister 后 register，留下开着的登录项）。改动的线程比发起它的
  页面活得久（切换分类、关掉设置再开），所以 `autostart` 的 `set` 和 `state` 在全应用一次只做一个。页面打开时也在
  另一个线程上读状态，读到之前开关同样不接受按动：重开的页面等进行中的改动做完，读到的是改动之后的，视图线程
  不跟着等。没有用排队只做最新一次的办法，那要再加序号，为一个很少连按的
  开关不值得。状态是 `requiresApproval`（在系统设置里被关掉了）时打开
  系统设置的登录项页面。只在开关上调用 `register`，启动时不调：否则用户在系统设置里关掉的又会被打开。
  - 只在 bundle 里能用：`cargo run` 的二进制没有 bundle id，不显示开关。最低 macOS 12，12 上没有 `SMAppService`
    这个类，也不显示（直接用会 panic）。
  - 没有考虑旧的 `SMLoginItemSetEnabled`（要在 bundle 里另带一个辅助应用）和 `SMAppService.agent`（LaunchAgent
    的 plist 能直接带 `--background`，但它列在"允许在后台"而不是"登录时打开"里，用户找不到它是什么）。
- **怎么知道是登录时的启动**：macOS 不给参数，看启动时的 Apple Event（`autostart::launched_at_login`，在
  `applicationDidFinishLaunching:` 里，那时它还是当前的事件）：
  - 旧的登录项打开应用时，"open application" 带 `keyAEPropData` = `keyAELaunchedAsLogInItem`：是登录时的启动。
  - 没人打开应用时（从 shell 或由 launchd 直接启动），AppKit 给自己发一个空的 "open application"，发送方
    （`keySenderPIDAttr`）是自己的进程（实测，macOS 27）。有报告说 `SMAppService.mainApp` 的登录项由 launchd
    启动，没有启动事件；于是"没人打开、登录项开着"也算登录时的启动。从 shell 直接运行 bundle 里的二进制、登录项
    又开着时，因此也不开窗口，再启动一次就开。
  - Finder、Dock、`open` 打开的：不是。
  - Sparkle 装好更新后重启的应用也没人打开，登录项开着时会被当成登录时的启动，不开窗口（v0.1.1 实测，#402）。
    所以 Sparkle 重启前（`updaterWillRelaunchApplication:`）在 user defaults 里记下应用当时有没有窗口（看
    activation policy：有窗口时是 regular，常驻时是 accessory）和时间，下次启动先读它、读完删掉：两分钟内的
    才算，按它开窗口或继续常驻，不再看 Apple Event。重启没成功留下的旧记录不影响以后的启动。日志记
    `relaunching into the update window=…` 和 `relaunched into the update window=…`。
  - 日志记一行 `launched opened=… at_login=…`。⚠️ 还没在真的登录上确认过哪一种。
- **Linux**：XDG autostart 文件 `$XDG_CONFIG_HOME/autostart/net.yangkx.catmail.desktop`，GNOME、KDE 等桌面
  在登录时启动它，并列在自己的自启动设置里。`Exec` 带 `--background`，所以不用像 macOS 那样判断是不是登录时的
  启动（`launched_at_login` 在 Linux 上总是 false）。
  - 包外运行：自己写这个文件。文件就是设置：在就是开着，桌面关掉的（`Hidden=true`、
    `X-GNOME-Autostart-enabled=false`）读作关着，再打开时整个重写。`Exec` 是当前的可执行文件（`current_exe`），
    `TryExec` 让桌面在它不在了时跳过。文件名按 app id，不分是哪一份拷贝写的，同 macOS 的登录项按 bundle id 一样。
  - **Flatpak**（[打包](packaging.md#图形界面flatpak)）：沙箱内无权写入 `~/.config/autostart`，改由 Background portal 的 `RequestBackground` 写入 `flatpak run --command=catmail-gui net.yangkx.catmail --background`：
    - **状态记录**：portal 不提供读取接口，沙箱也看不到生成的 `.desktop` 文件，因此应用在配置目录（`config_dir`，由设置页作为参数传入，不另存全局变量，确保 `CATMAIL_CONFIG_DIR` 同样生效）里维护一个空标记文件 `open-at-login` 来记录最后一次答复。若用户在系统设置或后台权限中手动关掉了自启动，开关仍会显示开启；再次点击时会重新向 portal 询问：被禁止后台运行时关掉开关并报错，用户取消 portal 对话框则保持现状；若写入 `open-at-login` 失败，开关按 portal 的实际答复显示并报错。
    - **D-Bus 请求处理**：调用 `RequestBackground` 前先订阅对应请求对象（按调用者与 `handle_token` 命名）的 `Response` 信号，防止回复抢先到达而丢失。监听回复发送方（唯一名）是否离开总线：若接下请求的 portal 在答复前崩溃重启，新的 portal 不知晓旧请求，此时立刻停止等待并释放 `autostart` 锁，防止开关永久锁死；不监听 well-known 名是因为按需拉起 portal 时 well-known 名的主人会切换，那不算崩溃。调用时不传父窗口句柄（避免为此向工具包索取窗口句柄）。
    - **备选方案取舍**：未申请 `--filesystem=xdg-config/autostart:ro` 去直接读宿主机文件（仅为读一个开关多要一项文件权限不划算），也未用 nsh 的 `launch_at_login`（longbridge/nsh#1884，Flatpak 里不可用且 `Exec` 无法附带 `--background` 参数）。
- **Windows**：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 里以 app id 命名的值，
  `"catmail-gui.exe" --background`，登录时由系统启动，设置 › 应用 › 启动和任务管理器的"启动应用"都列着它。和 Linux
  一样，值就是设置：在就是开着，不管哪一份拷贝写的；打开时按当前的可执行文件重写（一样就不写），关掉时删掉。
  - 用户在设置或任务管理器里关掉时值还在，另在 `…\Explorer\StartupApproved\Run` 里记一个同名的二进制值，
    第一个字节是奇数（格式没有文档：没有或认不出的算允许）。这只有用户能在那里打开，读作 `NeedsApproval`，
    同 macOS 在系统设置里关掉的登录项；这时打开开关会打开设置的启动应用页（`ms-settings:startupapps`），开关仍是关的。
  - 命令最长 260 个字符，路径不是合法 Unicode 时不写（写成文本会指向别的文件），都报错。
  - 没有用 nsh 的 `login_item`：命令不能带 `--background`。

`--background` 只管这一次启动：已经有实例在运行时，它照样把 `Activate` 交给那个实例，主窗口会出来。

## 与 CLI 的关系

GUI 常驻就一直持有数据目录锁，CLI 更常遇到 `AlreadyRunning`。CLI 打不开数据目录时说明"catmail 应用
关掉窗口后仍在运行，先退出它"。让 CLI 经唤起服务所在的端点使用正在运行的引擎，另开 issue。

## 实施顺序

1. ✅ 引擎属于应用；"关闭窗口后保持运行"（Settings › General）；主窗口可以反复关闭、重开（#106）。
2. ✅ 单实例与唤起：数据目录里的 socket、激活令牌（#106）。
3. ✅ 引擎：`resume()`、自己发现睡眠、`Event::NewMail`，各有假服务器测试（#106）。
4. 系统通知：✅ Linux（#82）；✅ macOS；✅ Windows。macOS、Windows 换成 nsh 的（#413）。
5. 各平台托盘：✅ Linux（#107）；✅ macOS（#108）；✅ Windows（#109）。
6. `--background` 与开机启动：✅ `--background`；✅ macOS；✅ Linux；✅ Windows。

这几步最初在 GPUI 版上做完，换到 nsh 时外壳重写，frontend 里的部分没动。
