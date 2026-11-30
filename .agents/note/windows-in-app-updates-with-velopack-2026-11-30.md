# Windows 的应用内更新：Velopack 加自己签名的更新源

- 日期：2026-11-30
- 类型：功能
- Issue：#422 第 2、3 步

## 背景

Windows 版要有安装包，装好后能自己更新，体验和 macOS（Sparkle，#402）、Linux（Flatpak 仓库，#406）对齐。#422
定了用 Velopack：`Setup.exe` 按用户安装，`Update.exe` 在应用退出后替换 `current\` 并重启。这一步是应用这边：
依赖、启动时的钩子、发现和下载更新、重启、卸载时的清理。安装包和发布流程（第 4、5 步）之后再做。

## 决策

- **Velopack 用 1.3 的预发布版**（`=1.3.39-g8d2844f`）：最新正式版 1.2.161 带 zip 8（RUSTSEC-2026-0367 等五个
  公告）和没人维护的 derivative，`cargo deny` 过不了；1.3 两个都没有。不给 1.2 加忽略。开 `public-utils`：
  自己的 `UpdateSource` 要写出 `bundle::Manifest` 这个类型。
- **自己的更新源**（`feed.rs`），不用 Velopack 的 `HttpSource`：
  - Velopack 只拿更新源核对包的 SHA-256，更新源本身没有签名；包也没有 Authenticode 签名。这里先验
    `releases.<通道>.json.sig`（Ed25519，ring），对得上才交给 Velopack。
  - 用系统证书库（ureq 加 `rustls-platform-verifier`）：Velopack 的下载只认 webpki-roots，公司代理下会失败。
  - 不带 Velopack 加在请求上的 `localVersion`、`id`、`stagingId`；更新源列出的文件名只能是普通文件名。
  - 不读调试用的密钥变量：`CATMAIL_UPDATE_FEED` 换地址时，那里的更新源也要用正式的密钥签（`build_only`
    在 `release` environment 里，拿得到）。这样没有一条让装好的 app 认别的密钥的路。
- **关掉 Velopack 启动时自动安装**（`set_auto_apply_on_startup(false)`）：它在单实例之前，而 `Update.exe` 安装前会
  结束安装目录里所有在跑的进程，另一个开着写信窗口的实例也会被结束。改为确认是唯一的实例之后、引擎打开之前
  再装（`install_downloaded`），带上这次启动的参数；`Update.exe` 重启起来的那次不再试，装失败不会循环。
- **检查**：启动一分钟后一次，之后每六小时；失败只记日志。没有"检查更新"的入口，和 Flatpak 一样。找到过、还没
  下载的版本从更新源里撤回了，按钮也去掉。
- **别的数据目录的实例**（review 发现）：单实例按数据目录，`Update.exe` 却结束整个安装目录的进程。安装前用 Tool
  Help 看有没有别的进程跑着 `current\` 里的程序：有就启动时不装、"Restart to update"不退出并弹 toast（在退出之前
  问：退出走了一半再拒绝就晚了），交给 `Update.exe` 前再看一次。考虑过等另一个退出再装，没选：按钮按下去没反应，
  用户不知道在等什么。最后一次检查到 `Update.exe` 结束进程之间还有几秒（解压、旧版本的钩子），其间刚启动的另一个
  数据目录的应用仍会被结束（review 再次提出）：它才起来，没有可丢的东西，而开第二个数据目录要自己设
  `CATMAIL_DATA_DIR`。没为它加安装级的锁：借 Velopack 的锁会让下载期间打不开应用，自己的标记失败时会残留。
- **状态沿用 `Update`**：下载对应"更新中"，下载完对应"可以重启"（下次启动或按 Restart 时由 `Update.exe` 装）。
  原来的 `Installed` 改名 `Ready`、通知写"Update ready"：Windows 上那时还没装，按界面要做的事命名，两个后端都对。
  按钮、通知、`quit_then` 的重启都复用 Flatpak 那套。提醒的规则（主窗口开着不发、没什么可说时撤回）只写一遍，
  平台只给"发"和"撤"（Linux 是 GLib 的通知，Windows 是 nsh 的 toast，从应用的根发）。提醒从订阅时已有的状态开始
  （review 发现：监视线程先说了"可以重启"，提醒的循环后订阅、丢了它，`Watched` 又不会再说一遍）。通知被点后按 id 分给更新或
  新邮件，放在 `system::notification_pressed`，不在 `main.rs`；更新的那一支只在 Windows 编：Linux 的点击是 GLib
  的 action，macOS 的是 Sparkle 的提醒。
- **卸载钩子**删开机启动的 `Run` 值和 `StartupApproved` 里的标记（`autostart::forget`；应用里关掉开机启动时标记
  照旧留着，用户在设置里关的只能用户打开）、nsh 给 toast 登记的 AUMID 和它的 `CustomActivator` 指向的 COM 类（只认格式对的
  类 id，否则可能删掉整个 `CLSID`）、WebView2 的缓存 `%LOCALAPPDATA%\net.yangkx.catmail\WebView2`：只删这一层，上面的目录 nsh 当作应用的数据，它自己的
  卸载程序也留着。邮件、设置、
  密码留着。复制 nsh 算类 id 的哈希会和 nsh 的实现绑死，所以从登记里读它；整件事仍是照着 nsh 的写法删，
  ROADMAP 里记成 ⚠️，等 nsh 有"注销应用"的接口（longbridge/nsh#3712）。
- exe 的图标和 `VERSIONINFO` 没放进这一步：要打包脚本生成的 `.ico`，随第 4 步做。

## 方案

- 依赖：根 `Cargo.toml` 加 `velopack`、`ureq`（rustls、platform-verifier）、`ring`、`zip`（测试用）；
  `catmail-frontend` 只在 Windows 上依赖前三个，feed 的测试在所有平台上用 ring 和 ureq。`deny.toml` 改了
  webpki-roots 例外的说明（现在也进 Windows 的程序）。
- `catmail-frontend/src/system/update/feed.rs`：更新源的地址、公钥、验签、下载（带进度），所有平台都编来测试。
- `catmail-frontend/src/system/update/windows.rs`：`launching`（VelopackApp 的钩子）、`install_downloaded`、
  `watch`（线程、检查、下载）、`restart`、卸载清理；`system/registry.rs` 加 `delete_tree`。`UpdateManager` 每个
  进程只建一次：找安装要读 manifest、在安装目录里写一个文件试权限，启动时原来要做六遍，`watch` 还在 UI 线程上。
  feed 的测试用 testkit 的 `FakeHttp`（在自己的 tokio 运行时上），不另写服务器。
- `catmail-gui`：`main.rs` 调 `launching`、`install_downloaded`，Windows 上也 `update::start`，日志过滤加
  `velopack=info`；`system/update.rs` 加 Windows 的 toast 和 `pressed`；`shell::main_window_open` 在 Windows 上也编。
- 文档：background.md「更新（Windows）」，packaging.md「Windows」（id、更新源、签名），gui.md。
- 验证：
  - feed 的测试（本地 HTTP 服务器）：签名对的能读、改过的或别的密钥签的不认、没有签名或签名后多了字节不认、
    下载和进度、文件名只能在更新源旁边、编进去的公钥和 issue 里记的一致。
  - Windows 上（wine 里跑过）对着测试目录里的假安装和本地签名的更新源：发现 → 下载 → 可以重启、下次启动认出
    下载好的；别的密钥签的更新源什么都找不到；包和更新源对不上时下载失败、不留下待装的版本；测试进程自己
    不算安装。
  - Linux 上 fmt、clippy、全部测试、`cargo deny`；Windows（mingw 交叉编译）和 macOS（只做类型检查）的 clippy；
    三个平台的 deslop。`Update.exe` 真正的安装、重启、卸载要等安装包做出来后在 Windows 上试。
