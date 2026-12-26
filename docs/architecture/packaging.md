# 打包

[← 架构](../architecture.md)

> 状态：macOS 的磁盘映像（Apple 芯片）、Linux 的 Flatpak（自己的仓库，能自动更新，应用里提示更新）、Windows 的
> 安装包（Velopack，自己签名的更新源，能增量更新）和三个平台的 CLI 已实现。Windows 的安装、更新、卸载还要在
> 真机上验证（#422）。

## Linux

### CLI

`catmail-<版本>-<架构>-linux.tar.gz`（x86_64、aarch64），只有 `catmail` 和许可证。CI 在 Ubuntu 22.04（glibc 2.35，
GitHub 上最老的 runner）上用 rustup 的工具链构建：glibc 只向后兼容，程序能在哪些发行版上跑取决于构建时的 glibc。
CLI 不链接图形库：SQLite 编进程序，TLS 是 rustls 加系统信任库，密钥环走 zbus（纯 Rust 的 D-Bus）。

### 图形界面：Flatpak

GUI 发布在我们自己的 Flatpak 仓库里（`https://catmail.yangkx.net/flatpak/`，见下面的"仓库与更新"），
x86_64、aarch64 两个架构。用 `flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref`
安装；release 上另有单文件 bundle `catmail-<版本>-<架构>.flatpak`，装上后同样从仓库更新。两种都记着 Flathub 的
地址，缺的 runtime 从那里装。运行时是 GNOME runtime（`org.gnome.Platform` 51），GTK 4
和 WebKitGTK 6.0（及其运行依赖）都来自它（`catmail-gui` 本身未开启 nsh 的 GStreamer 声音 feature），包里只有
`catmail-gui` 和 `catmail` 两个程序（bundle 约 17 MB）。

**为什么不是 AppImage。** GPUI 版发布过 AppImage（只要带几个 X11 库）。换成 nsh 之后 GUI 链接 WebKitGTK，
带上它要过三关，每一关都只有 hack：

- WebKit 的辅助进程（WebKitWebProcess、WebKitNetworkProcess）的路径编译在库里（`PKGLIBEXECDIR`），
  `WEBKIT_EXEC_PATH` 只有开发者构建才认。只能改 `.so` 里的字符串，再让 AppRun 先 `cd` 进挂载目录。
- 6.0 的网页进程一定跑在 bwrap 沙箱里，沙箱只挂 `/usr`、`/lib*`、`PKGLIBEXECDIR` 和 `LD_LIBRARY_PATH`，看不到
  AppImage 的挂载点；还要宿主机有 bwrap、允许非特权 user namespace（Ubuntu 24.04 默认用 AppArmor 限制）。退路
  `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS` 意味着不开沙箱渲染陌生人的 HTML。
- 包里的 WebKit 冻结在构建时，每个 WebKitGTK 安全公告都要我们重发一版；GNOME runtime 由 Flathub 更新。

另外 GTK 4.14 和 WebKitGTK 6.0 要 Ubuntu 24.04 起，基线升到 glibc 2.39，包也会超过 150 MB。Flatpak 里
WebKit 的沙箱照常工作：网页进程由 `flatpak-spawn --sandbox` 起在子沙箱里。

**权限**（`net.yangkx.catmail.yml` 的 `finish-args`）：声明网络、Wayland（X11 兜底）与 `/dev/dri` 访问权限；D-Bus 方面，会话总线上额外允许访问两个名称，系统总线上允许访问两个名称：

- `org.freedesktop.secrets`：`keyring` 直接说 Secret Service（zbus），不走 portal。
- `org.kde.StatusNotifierWatcher`：托盘。沙箱里 nsh 另开一条会话总线连接，用它的唯一名向 watcher 注册托盘项，不占
  `org.kde.StatusNotifierItem-<pid>-<n>`（沙箱里每个应用的 pid 都是同一个小数字，会撞名；longbridge/nsh#3681），
  所以不要 `--own-name`。
- `org.freedesktop.timedate1`（系统总线）：nsh 从 timedated 读系统的时区，并跟着它的改动变。没有它，沙箱里只能
  读启动时的 `/etc/localtime`，换了时区要重开应用才显示新的时间。
- `org.freedesktop.login1`（系统总线）：听 logind 的 `PrepareForSleep`，醒来就同步（见
  [后台运行](background.md#系统睡眠与唤醒)）。只收信号，不调用它的方法。没有它，引擎自己发现睡眠，最多晚 30 秒。

其余都走 portal，不用额外权限：

- 通知：GLib 在沙箱里自动用 Notification portal。点击由 portal 对 app id 的总线名调用 `ActivateAction`，应用
  自己占用这个名字（Flatpak 默认允许占用自己的 id），见[后台运行](background.md#系统通知)。
- 打开链接和附件（`GtkUriLauncher`、`GtkFileLauncher`）、保存附件（`GtkFileDialog`）。
- 开机启动：Background portal 的 `RequestBackground` 替沙箱写 autostart 文件（见[后台运行](background.md#开机启动)）。

**数据目录**在 `~/.var/app/net.yangkx.catmail/data/catmail`，与包外的 CLI（`~/.local/share/catmail`）不是同一个，
所以 CLI 也打进包里：`flatpak run --command=catmail net.yangkx.catmail`。

**构建**：`packaging/linux/build-flatpak.sh`，本地和 CI 都用它。构建没有网络：脚本先 `cargo vendor`
（crates.io 和 git 依赖）到 `target/flatpak/vendor`，生成指向它的 cargo 配置，manifest 把两者作为 source 带进去，
用 SDK 扩展 `rust-stable` 的工具链编译。本地运行 `packaging/linux/build-flatpak.sh` 构建、为当前用户安装并打出
bundle（`--no-install` 只打 bundle，它不会更新，发布用的见下面的"仓库与更新"）；要 flatpak-builder（或 Flathub 的 `org.flatpak.Builder`）和 cargo。和 AppImage
不同，NixOS 上也能打出能分发的包：编译在 SDK 里进行，不碰 Nix 的工具链。

#### 仓库与更新

**不上 Flathub。** 它的生成式 AI 政策要求 manifest 里没有 AI 生成或辅助的内容（声明了也不行），投递 PR 也不能
由 AI 来开或回复，这个项目做不到。Flatpak 本来就支持任何人托管仓库：Flathub 本身也只是一个签了名的 OSTree
仓库。

- **托管**：Cloudflare R2 的 bucket `catmail`，绑在 `catmail.yangkx.net` 上，仓库在 `flatpak/` 下（macOS 的更新源在 `macos/`、
  Windows 的在 `windows/`，见各自的一节）。和 appcast 一样，只有地址写死在装好的 app 里（remote 的配置），所以用自己
  的域名。OSTree 仓库是一个目录，里面是按内容寻址的大量小文件，GitHub release 放不下。
- **缓存**（Cloudflare 的 Cache Rules，按顺序）：`/flatpak/` 下一律不缓存，`summary`、`summary.idx`、`config`、
  `refs/`、`delta-indexes/` 每次发布都会变；之后一条让 `objects/`、`summaries/` 在边缘缓存一年，它们按内容命名，
  生成后不变。但 400–599 的响应不缓存：一个对象在上传完之前被请求过一次，它的 404 就会留一年，文件已经在 R2
  里，客户端却拿不到。`deltas/` 不缓存：路径只由两端的提交决定，同一个增量再生成一次（重跑同一个版本时，补的
  那两个会重新生成）字节不同，缓存着的旧 superblock 就和新的对不上。
- **分支** `stable`（manifest 的 `branch:`，ref 的最后一段，不是 git 分支）：Flathub 给正式版的名字；`master`
  一般表示从 git 每天构建的版本。
- **签名**：使用一把专用于仓库的 Ed25519 密钥，永不过期（ostree 不承认过期密钥签名的内容），指纹为 `B8FE97D5D51D05DA84BE4273946D64CCD6168D33`。公钥位于 `packaging/linux/catmail-flatpak.gpg`，私钥保存在 GitHub `release` environment 的 `FLATPAK_GPG_PRIVATE_KEY` 中，另有离线备份和吊销证书。这里不使用个人密钥，因为私钥需要放进 CI，而公钥写死在每个已安装的应用里且 Flatpak 没有自动轮换密钥的机制，必须与个人密钥的生命周期解耦。该私钥不设口令：即使设了口令，也只能存放在同一个 `release` environment 中，不能增加额外保护。提交和 summary 均需签名。
- **增量**：仓库留每个 ref 的最新版本和它之前的三个（`--prune-depth=3`），从这三个各有一个静态增量；更早的版本
  逐个下载变了的对象，照样能更新。`build-update-repo --generate-static-deltas` 只出从父提交（和从零）的增量，
  还会删掉别的增量，所以另外两个由 `ostree static-delta generate` 在它之后补上，再跑一次不带它的
  `build-update-repo` 重建增量索引和 summary。
- **bundle**：`build-flatpak.sh` 打的 bundle 没有签名、不带仓库地址。发布的 bundle 带 `--repo-url` 和
  `--gpg-keys`，装上后 flatpak 加一个 `catmail-origin` remote，从仓库更新；带了密钥，flatpak 就要求 bundle 里的
  提交有它的签名，所以它只能从签好名的仓库里打。
- `packaging/linux/net.yangkx.catmail.flatpakrepo`（加 remote）和 `.flatpakref`（装应用）放在仓库旁边。仓库的
  地址、标题和 runtime 的来源，脚本都从这两个文件读（`packaging/linux/manifest.sh` 读它们和 manifest 的 id、
  分支，两个脚本共用）；`tests/packaging.rs` 核对它们和 manifest 的分支、彼此的地址、公钥文件一致。
- AppStream 元数据里提交的只是一个空的 `<releases/>`：构建时 manifest 用 `packaging/release-notes.py metainfo`
  从 `CHANGELOG.md` 填上每个版本、日期和说明（见下面的"发布"），装成 `metainfo.xml`。GNOME Software 和
  `flatpak remote-ls --columns=version` 显示的版本号来自最新的那条，GNOME Software 显示的更新说明来自各条的
  `<description>`。说明只在 changelog 里写一份，元数据里不存第二份。
- 应用自己经 Flatpak portal 发现和安装更新，再重启到新版本：见[后台运行](background.md#更新flatpak)。

`packaging/linux/update-flatpak-repo.sh <仓库目录> <bundle>...` 做上面这些，本地和 CI 都用它。每个 bundle 的提交
用 `build-commit-from` 接到仓库里同一个 ref 上：新提交的父提交是上一个版本，增量和修剪都沿着这条链；内容和上一个
提交一样时不加提交，重跑是安全的。发布的 bundle 输出到 `target/flatpak/signed/`。最后它像装好的 app 那样加一个
remote，检查签名，以及每个架构的 ref 都指向本地仓库里的那个提交；版本号来自各架构的 AppStream 数据，flatpak
只加载本机架构的那份，所以只检查本机架构显示的是 changelog 里最新的版本（`release-notes.py latest`）。`--check <仓库目录>` 对发布出去的仓库
做同样的检查：它提供的必须正是刚传上去的。`--test-key` 用一把临时生成的密钥签名，`CATMAIL_FLATPAK_URL` 换 bundle 里的仓库地址（`file://` 的本地
目录），这样在本地就能试整个更新流程。

留下的约定：

- 桌面文件、AppStream 元数据（`packaging/linux/`）的 id 都是 `net.yangkx.catmail`，与 `APP_ID` 和 Flatpak 的
  app id 相同。`APP_ID` 只在 `catmail-core` 里定义，数据目录由它的三段拼出；包里的文件引用不了它，由
  `catmail-frontend` 的集成测试（`tests/packaging.rs`）核对：文件名、`id:` 和安装路径、`Icon=`、
  `StartupWMClass=`、`<id>`、`<launchable>` 和 `Info.plist` 的 bundle id。打包脚本不写 id，从 manifest、
  `Info.plist` 里读。每个窗口都设了这个 app id（Wayland 的 app id、X11 的 `WM_CLASS`），桌面文件的 `StartupWMClass`
  也是它。任务栏、Alt-Tab 靠它找到窗口的图标和名字。
- 图标用固定亮色的 `catmail-light.svg`：图标加载器不理会 `catmail.svg` 里的媒体查询。
- 不用 Nix 打包（把整个闭包连同 Nix 的 glibc 一起放进去）：GL / Vulkan 驱动只能来自宿主机，链接的是宿主机的
  glibc，和 Nix 的对不上（nixGL 要解决的就是这个）。

## macOS：磁盘映像

GUI 发布为 `catmail-<版本>-aarch64.dmg`，里面是 `catmail.app` 和一个指向 `/Applications` 的链接，拖过去
就装好了。CLI 另发 `catmail-<版本>-aarch64-macos.tar.gz`（`catmail` 和许可证）。只出 Apple 芯片的包：
Intel Mac 越来越少，universal 二进制要把包撑大一倍。

`packaging/macos/build-dmg.sh` 做全部工作，本地和 CI 都调用它：一次 `cargo build` 构建两个二进制（分两次时
各自合并 feature，CLI 那次会把共用的依赖重编一遍），检查，组装
bundle，签名、公证，打成磁盘映像和 tarball，输出到 `target/macos/`。要 Apple 芯片的 Mac 和 Xcode。
GUI 是 nsh 的 AppKit 后端，正文用系统的 WKWebView；bundle 里除了更新器 Sparkle，不带别的库和字体。

```
catmail.app/Contents/
  Info.plist                      由 packaging/macos/Info.plist 填入版本号
  MacOS/catmail-gui
  Frameworks/Sparkle.framework    更新器，见下面的"自动更新"
  Resources/catmail.icns
  Resources/licenses/             本项目和 Sparkle 的许可证
```

- **最低 macOS 12**（沿用 GPUI 版定下的）：脚本按它设 `MACOSX_DEPLOYMENT_TARGET` 链接，`LSMinimumSystemVersion`
  也是它。脚本检查两个二进制只含 arm64、
  `minos` 是 12.0，并且只链接 `/System/Library` 和 `/usr/lib` 下的库：从 Homebrew 或 Nix 链进来的库
  在用户的 Mac 上没有。
- **为什么一定要 bundle。** 没有 bundle 时菜单栏显示可执行文件名、Dock 没有图标；系统通知
  （`UNUserNotificationCenter`）在 bundle 外会让进程崩溃，nsh 在那里不碰它，新邮件通知因此只在 bundle 里有；
  LaunchServices 也按 bundle 把再次打开交给已在运行的那个（见[后台运行](background.md#单实例与唤起)）。bundle id 是 `net.yangkx.catmail`，与 `APP_ID`
  和数据目录的限定名相同。
- **图标**：通过 `resvg` 将 `catmail-light.svg` 渲染成位图（与 Windows 共用 `packaging/resvg.sh` 从 crates.io 固定安装的版本；CI 按版本缓存已安装的 `resvg`——由于 PR 分支写入的缓存仅自身可见，最终发布构建只会命中 `main` 分支安装并缓存的版本）。原图标底板在 512 尺寸中占 480，直接导出会比 macOS 系统图标大一圈，因此脚本会调整 `viewBox`，让底板落入 Apple 图标网格的 `824/1024` 区域以留出四周标准边距，再由 `iconutil` 生成 16 到 1024 像素的 `.icns`。
- **签名**：Developer ID Application 证书，开 hardened runtime（公证的要求），带安全时间戳。由里往外签，
  不用 `--deep`（Sparkle 文档的顺序）：Sparkle 的 `Autoupdate`、`Updater.app`、framework，最后是 app。不需要任何
  entitlement：没有 JIT、不进沙盒，钥匙串用的是不要 entitlement 的 generic password（`keyring`）。钥匙串
  条目只信任创建它的程序的签名要求（团队 ID 加 bundle id）；有 team ID 的 Developer ID 签名的后续构建直接能读，
  未签名的开发构建、CLI 读 GUI 存的密码时，系统会问一次是否允许。CLI 的签名标识通常是 bundle id 加 `.cli`。
  本地构建见下面两条：本地证书让签名要求固定，但 login keychain 的 `partition_id` 仍随 CDHash 变化，所以改用
  私有钥匙串。
- **公证**两轮，用 App Store Connect API key（`notarytool`，以 Apple 的结论为准，不是退出码；不通过时
  打印公证日志）。第一轮把 app 和 CLI 打成一个 zip 提交，通过后把票据钉在 app 上，这样从磁盘映像拷出来的
  app 离线也能打开；单个可执行文件钉不了票据，CLI 由 Gatekeeper 联网查。第二轮提交签好名的磁盘映像，
  钉上票据，最后用 `spctl` 按 Gatekeeper 对下载文件的规则检查磁盘映像和 app。
- **本地固定签名**：ad hoc 签名的 designated requirement 是二进制的 CDHash，每次重新编译都会变，macOS 的钥匙串 ACL（记录允许访问条目的程序签名要求）因而在每次本地更新后都重新询问每个账户的钥匙串密码。`packaging/macos/local-signing.sh` 在 `$HOME/Library/Application Support/Catmail-Local-Signing/` 的私有钥匙串（路径里不要带多余空格：`security` 对带空格路径的解锁会失败）里生成一张自签名的代码签名证书 `Catmail Local Signing`；`build-dmg.sh` 在没有 `CATMAIL_SIGN_IDENTITY` 时自动发现并使用它（`--keychain` 指向该钥匙串），不参与公证和 Sparkle 更新签名。签名要求因此固定为 `identifier "net.yangkx.catmail" and certificate root = H"…"`，同一证书签名的后续本地构建的签名要求不变；但 login keychain 条目还带每次构建都变化的 `partition_id` ACL（见下一条），不能只靠这张证书避免再次询问。没有本地证书时脚本仍 ad hoc 签名并提示可以运行该脚本。
- **本地构建的密码库**：`$HOME/Library/Keychains` 里的条目会被 macOS 加上 `partition_id` ACL（Developer ID 为 team ID；自签名或本地证书退化为每次构建都变化的 CDHash），因此即使签名要求固定，本地重建仍会在每个账户上重新弹密码，并行读取时更会堆出一串窗口。`build-dmg.sh` 在选中 `Catmail Local Signing` 时给构建环境设 `CATMAIL_LOCAL_KEYCHAIN=1`，`catmail-core` 的 `LocalKeychainSecrets` 便把密码存进 `$HOME/Library/Application Support/Catmail-Local-Build/accounts.keychain-db`：该文件不在 `~/Library/Keychains` 内，不生成 `partition_id` ACL；同一私有目录的 `accounts-keychain-password`（`0600`）保存随机生成的钥匙串密码。条目的 ACL requirement 是当前本地证书根加 identifier `net.yangkx.catmail`，同一证书签名的后续本地构建直接能读；本地构建的 CLI 也用同一个 identifier 签名，以便与 app 共用这个本地钥匙串。读取期间禁用钥匙串交互；本地钥匙串打不开或删除失败都直接报错，不回退到 login keychain，也不弹窗。由 login keychain 迁入时，用旧构建导出带密码的加密完整备份，再由新构建恢复写入本地钥匙串。发布构建不带 `CATMAIL_LOCAL_KEYCHAIN`，仍用 login keychain。
- 没有签名身份时（或没有本地证书）一律 ad hoc 签名、不公证：只能在构建的那台 Mac 上运行，PR 用它检查打包能跑通。
- **自动更新**用 Sparkle 2（[#402](https://github.com/yangkx1024/cat-mail/issues/402)），支持增量更新。
  - GUI 启动时（`shell/appkit/updater.rs`，在建菜单之前）加载 bundle 里的 framework，起一个
    `SPUStandardUpdaterController`。不在 bundle 里（`cargo run`）时不起；bundle 没有 Sparkle 或没写更新源时也不起，记一行警告。应用
    照常运行。ad hoc 签名的包（PR、本地没有签名身份）也加载不了：hardened runtime 的库校验只让
    加载 Apple 或同一团队签名的库，ad hoc 签名没有团队。这样的包没有更新器，要试更新得用 `build_only` 的包；
    不为它关掉库校验（`disable-library-validation`）。应用菜单在 About 下面多一项"Check for Updates…"，目标是这个 controller（检查进行中时它把菜单项变灰）。
  - 何时检查、是否自动下载用 Sparkle 的默认：第二次启动时问一次要不要自动检查，找到更新时用 Sparkle 自己的窗口，
    不静默安装。设置都在 Sparkle 自己的 user defaults 里，不进 `settings.json`。
  - **定时检查找到更新时怎么提示**（Sparkle 的 gentle reminders，`shell/appkit/updater/reminders.rs`）：
    - 有窗口时应用是 regular 的，用 Sparkle 自己的做法，本来就不打扰：应用在前台、刚启动时直接显示，否则等用户回到应用再显示。
    - 常驻（accessory，没有窗口）时，Sparkle 会马上把窗口放在别的应用后面，刚启动（登录时）还会把它
      提到最前。这时改由应用处理：发一条系统通知"Update available"，点它才显示 Sparkle 的窗口（`checkForUpdates:`）；
      之后从托盘打开窗口（`Window::present` 从 accessory 切回 regular）也会显示。用户看过、装了、跳过或
      出错时撤掉通知（`standardUserDriverDidReceiveUserAttentionForUpdate:`、`standardUserDriverWillFinishUpdateSession`）。
    - 不让发通知（没授权，或者引擎没打开过、还没问过）时，直接显示 Sparkle 的窗口，和以前一样：不然更新就没人看得到了。
    - 提醒是 nsh 的通知（id 是 `update`，不响），和新邮件的一样经应用的根发出、撤掉；点击由根交给
      工具包（`appkit::notification_pressed` → `updater::pressed`），回到主线程显示 Sparkle 的窗口。
    - 手动"Check for Updates…"总由 Sparkle 自己显示。
  - 安装时 Sparkle 用 `NSRunningApplication terminate` 让应用退出，和 Dock 的 Quit 一样走
    `applicationShouldTerminate:`（[退出](background.md#退出)）：写信窗口先存好；有一个关不了时退出取消，
    Sparkle 的安装程序继续等，应用之后退出时再装。
  - updater delegate（`updater/delegate.rs`）总是装上：设了 `CATMAIL_UPDATE_FEED` 时换一个更新源（Sparkle 的
    `feedURLStringForUpdater:`，没设时返回 nil，读 `SUFeedURL`），用来在发布前试升级；其余回调把检查、下载、
    安装记进应用的日志（见[日志](logging.md#更新)）。
  - 脚本从 Sparkle 的 GitHub release 下载固定版本，校验 sha256（Sparkle 不发布校验和，用的是固定版本时
    下载到的那份），解压在 `target/macos/tools/` 下，下次直接用。
  - 放进 bundle 时删掉 XPC 服务（只有进沙盒的 app 用），用 `ditto --arch arm64` 拷，可执行文件只留 arm64，和 app 一样。
  - GUI 不链接它，运行时用 `NSBundle` 加载：开发构建和不在 bundle 里的运行没有它也照常运行，上面"只链接
    系统库"的检查也不用改。
  - 更新源 `SUFeedURL` 是 `https://catmail.yangkx.net/macos/appcast.xml`（R2 的 `catmail` bucket 的 `macos/` 下），
    更新包和增量包放在它旁边，和 Flatpak 仓库、Windows 的更新源一样用自己的域名：只有这个地址写死在发出去的
    app 里，appcast 里的下载地址每次发布都能换。不放 GitHub release：增量包要从旧版本的完整包算，旧版本的包得
    一直留在一个地方，三个平台的更新也都在 R2 上，一起管。Cloudflare 对 `/macos/` 一律不缓存：appcast 每次发布都
    变，同一个版本重跑时 zip 和增量包重新公证、签名，字节不同（和 `/windows/` 一样）。
  - `SUPublicEDKey` 是更新包 EdDSA 签名的公钥；私钥在 `release` environment 的 `SPARKLE_ED_PRIVATE_KEY`，
    另有离线备份。私钥丢了，已经装好的版本就再也收不到更新。
  - **更新包和 appcast**：设了 `CATMAIL_UPDATE_KEY`（放私钥的文件）且公证时，脚本在钉好票据之后
    把 app 打成 `catmail-<版本>-aarch64.app.zip`（`ditto -c -k --sequesterRsrc --keepParent`，Sparkle 文档的
    做法），再用 Sparkle 自带的 `generate_appcast` 生成 `appcast.xml` 和增量包，都放在 `target/macos/updates/`。
    不公证的包不出更新：Sparkle 装更新时不经过 Gatekeeper。
    - `generate_appcast` 给完整包和增量包签名，从 app 里读出最低 macOS（`LSMinimumSystemVersion`）和架构写进
      appcast。只留这个版本的一条（`--maximum-versions 1`）：Sparkle 只看最新的那条，目录里的旧
      zip 只是用来算增量包的（`generate_appcast` 会给它们各列一条，没有说明）。下载地址前缀是 `SUFeedURL`
      所在的目录。
    - 增量包从 `CATMAIL_DELTA_FROM` 目录里每个旧版本的 `.app.zip` 各算一个（`catmail<新>-<旧>.delta`），
      没设时只有完整包。目录里这次的版本和更新的版本跳过：`build_only` 构建的版本可能已经发布过，旧分支上的
      版本比更新源里的旧。旧版本必须是更新源里发布的那个钉了票据的 zip，不能在本地重新构建：这样增量包
      打出来的 app 和完整包里的每个字节都一样，离线也能打开。和这次版本相同的 zip 跳过。
    - `CATMAIL_RELEASE_NOTES` 是一个 Markdown 文件，嵌进 appcast（`sparkle:format="markdown"`），Sparkle 的更新
      窗口里显示。
    - `generate_appcast` 在私钥和 app 的 `SUPublicEDKey` 对不上时只警告、把签名留空。脚本检查每个 enclosure
      都有签名、appcast 里只有这个版本的一条（旧版本里混进一个更新的 zip 时，留下的会是它），不对就失败：
      不然发出去的 appcast 装不上。
    - 少了某个旧版本的增量包只警告，不失败：增量包超过完整包的 7/8 时 Sparkle 故意不出（不打印任何东西），
      算不出来时它也只警告。那个版本就下载完整包，照样能更新，不该因此发不了版。
    - 它把解开的旧版本缓存在 `~/Library/Caches/Sparkle_generate_appcast`，CI 的机器用完就丢，本地可以删。

### CI 里的签名

身份和公证的 key 是 `release` environment 的 secrets，只有手动运行（发布和 `build_only`）用它：

| Secret | 内容 |
|---|---|
| `MACOS_CERTIFICATE`、`MACOS_CERTIFICATE_PASSWORD` | Developer ID Application 证书和私钥导出的 `.p12`（base64）及其密码 |
| `APPLE_TEAM_ID` | 团队 ID，用来挑出身份、核对签名 |
| `APPLE_API_KEY`、`APPLE_API_KEY_ID`、`APPLE_API_ISSUER_ID` | App Store Connect 的 API key（`.p8` 的内容）、key ID、issuer ID，角色 Developer |
| `SPARKLE_ED_PRIVATE_KEY` | Sparkle 的 EdDSA 私钥（`generate_keys -x` 导出的内容），给更新包和增量包签名 |

workflow 建一个临时钥匙串，导入 `.p12` 和它链到的中间证书 Developer ID Certification Authority G2
（从 Apple 下载，校验 sha256），再把身份的 SHA-1、团队 ID 和 key 的路径交给脚本
（`CATMAIL_SIGN_IDENTITY`、`CATMAIL_TEAM_ID`、`CATMAIL_NOTARY_KEY`、`CATMAIL_NOTARY_KEY_ID`、
`CATMAIL_NOTARY_ISSUER`）。本地签名、公证也是设这几个变量。Sparkle 的私钥同样写进临时文件，交给
`CATMAIL_UPDATE_KEY`。

## Windows

图形界面用 [Velopack](https://velopack.io) 打包：`Setup.exe` 按用户装到 `%LocalAppData%\catmail`，不要管理员权限；
之后从 catmail 自己的更新源更新，支持增量包。应用这边怎么发现、下载、安装和卸载见
[后台运行](background.md#更新windows)。

- **id**：packId 是 `catmail`，决定安装目录。不用 `net.yangkx.catmail`：nsh 的 WebView2 数据就在
  `%LOCALAPPDATA%\net.yangkx.catmail`，安装目录会把它包进去。AUMID 是 `APP_ID`（`vpk pack --aumid`，
  应用启动时 `VelopackApp` 也设它）：Velopack 默认的 `velopack.catmail` 和 nsh 为 toast 登记的、任务栏分组用的
  对不上。
- **更新源**：`https://catmail.yangkx.net/windows/`（R2 的 `catmail` bucket 的 `windows/` 下），每个架构一个通道
  （`win-x64`、`win-arm64`），Velopack 的 `releases.<通道>.json` 和包放在一起。和 appcast、Flatpak 仓库一样，装好的
  app 里只写死这个地址（`system/update/feed.rs` 的 `URL`），包的名字从更新源读。不放 GitHub release：更新源列着之前
  版本的增量包，一条增量链横跨好几个 release，`releases/latest/download/` 只有最新那个 release 的文件。
  Cloudflare 对 `/windows/` 一律不缓存（同一个版本重跑，包的字节就不同，和 Flatpak 的 `deltas/` 一样）。`CATMAIL_UPDATE_FEED` 换一个更新源（比如本地的 HTTP 服务器），用来试更新，那里的更新源也要用同一把
  密钥签。
- **签名**：Velopack 只核对包的 SHA-256 和更新源里写的一样，更新源本身不签；包也没有 Authenticode 签名。所以
  发布时用一把只给它用的 Ed25519 密钥签 `releases.<通道>.json`，签名（64 字节，`openssl pkeyutl -sign -rawin`
  的输出）放在旁边的 `releases.<通道>.json.sig`。应用用自己的 Velopack 更新源（`UpdateSource`）读：签名对得上
  才交给 Velopack，Velopack 再拿它核对包，从签名到安装每一步都有校验。私钥在 `release` environment 的
  `WINDOWS_FEED_PRIVATE_KEY`（PKCS#8 PEM），另有离线备份；公钥（base64
  `wvoKOYjBaXl9ZjbTIorKcOmw0dSvMk0TMMI2/t0lJ/U=`）编在应用里，换密钥要先发一个两把都认的版本。不设密码、不过期，
  理由和 Flatpak 的密钥一样。不复用 Sparkle 的密钥：两把的寿命分开管。
- 同一个更新源也替 Velopack 下载包，用系统的证书库（和收发信一样，`rustls-platform-verifier`）：Velopack 自己的
  下载只认 webpki-roots，装了自己根证书的公司代理下会失败。也不带 Velopack 加在请求上的版本号和 id。
- Velopack 用 1.3 的预发布版：最新正式版 1.2 带着有公告的 zip 8 和没人维护的 derivative，`cargo deny` 过不了。
  crate 和打包用的 `vpk` 要同一个版本，一起升级：打包脚本按 `Cargo.lock` 里 velopack 的版本装 vpk。
- 第一版没有 Authenticode 签名：下载的 `Setup.exe` 会被 SmartScreen 拦（"更多信息 → 仍要运行"），应用自己下载的
  更新不经过它。以后有了证书，给 `vpk pack` 加 `--signTemplate` 或 `--azureTrustedSignFile`。

### 构建：`build-windows.sh`

`packaging/windows/build-windows.sh` 在 Windows 上（Git Bash，MSVC）构建 release 的 `catmail-gui` 和 `catmail`，
架构是本机的：CI 里 x86_64 在 `windows-latest` 上、aarch64 在 `windows-11-arm` 上各构建一份。

- **C 运行库静态链接**（`-C target-feature=+crt-static`，cc crate 编的 SQLite、ring 也跟着用 `/MT`）：机器上不用有
  Visual C++ 运行库。Velopack 能在安装前装它（`--framework vcredist…`），但那要管理员权限。WebView2 的 loader 是
  webview2-com 静态链进去的，不用带 `WebView2Loader.dll`；WebView2 运行时本身由 `Setup.exe` 补装（见下）。脚本用
  rustup 的 `llvm-objdump`（`llvm-tools` 组件）检查两个 exe 的架构，以及它们只加载 Windows 自带的 DLL。
- **图标**：resvg（`packaging/resvg.sh` 固定的版本和安装，和 macOS 共用）把 `catmail-light.svg` 画成 16–256 像素的 PNG，脚本拼成
  `catmail.ico`（Vista 起 Windows 认 PNG 格式的图标图像）。Windows 的图标铺满方块，不像 macOS 留边。
- **exe 的资源**：`catmail-gui` 的 `build.rs` 用 winresource（MSVC 用 rc.exe，MinGW 用 windres）编进版本信息，
  `ProductName` 和 `FileDescription` 是 `catmail`（任务管理器、"打开方式"显示的名字）；`CATMAIL_WINDOWS_ICON`
  指着 `.ico` 时把它作为图标组 1 编进去：资源管理器、开始菜单的快捷方式、任务栏都显示它，nsh 的窗口类也读图标组 1。
  开发构建没有这个变量，只有版本信息，窗口的图标照旧由应用启动时写的 `.ico` 给（`system::app_icon`）；toast
  的图标一直是那个文件。
- 再跑一次：图标的字节没变就不重写（`build.rs` 跟着它的修改时间重编 exe）；用 `--target` 构建，静态链接的产物在
  `target/<目标>/release`，构建脚本、过程宏和平常的 release 构建共用，切换不用整个重编。
- 产出：`target/windows/catmail-<版本>-<架构>/`，里面 `app/` 是装好后 `current\` 里的东西（`catmail-gui.exe` 和
  许可证），旁边是 `catmail.ico`；CLI 是 `catmail-<版本>-<架构>-windows.zip`（`catmail.exe` 和许可证，用 Windows
  自带的 tar 打 zip，Git Bash 的 tar 不会）。CLI 不放进安装包：放进去也不在 PATH 里，而且 `Update.exe` 安装前会
  结束安装目录里所有的进程，正在跑的 `catmail serve` 会被它杀掉。

### 安装包和更新源：`update-windows-feed.sh`

`packaging/windows/update-windows-feed.sh <feed> <build>...` 把构建加进更新源的本地副本（空目录就是新建一个），
每个构建打进它架构的通道。vpk 在 Linux 上也能打 Windows 的包（`vpk [win] pack`），CI 里在 `ubuntu-24.04` 上跑，
两个架构一起。

- `vpk pack` 的参数：`--packId catmail`、`--aumid`（见上），`--mainExe catmail-gui.exe`，`--icon`（`Setup.exe` 和
  "已安装的应用"里的图标），`--channel` 和 `--runtime` 是 `win-x64` 或 `win-arm64`，`--packAuthors` 和 AppStream
  元数据的开发者一样（脚本里自己写一份，`tests/packaging.rs` 核对两者一致）。`--framework webview2`：少数没有 WebView2 运行时的 Windows 10 上，安装前先装它。
  `--shortcuts StartMenuRoot`：只在开始菜单建快捷方式，不放桌面。`--noPortable`：不出便携版，开机启动和 toast
  都把 exe 的路径写进注册表，目录一搬就失效。`CATMAIL_RELEASE_NOTES` 是这个版本的说明（Markdown），写进包和
  更新源。
- 出来的是完整包 `catmail-<版本>-<通道>-full.nupkg`、从前一个版本算的增量包 `…-delta.nupkg`、更新源
  `releases.<通道>.json`，和 `Setup.exe`：安装包里就是这个完整包，脚本把它改名成
  `target/windows/setup/catmail-<版本>-<架构>-setup.exe`。vpk 另写的 `assets.<通道>.json` 和 `RELEASES-<通道>`
  （给它自己的上传命令和 Squirrel 的旧客户端）删掉。
- **保留几个版本**：vpk 不会合并原有更新源，而是按目录中现存的包完全重写，因此本地副本必须包含所有需要保留的包（CI 会先从 R2 拉取整个 `windows/` 目录）。每个通道保留最新的四个版本，更早的包在打包前删除，策略与 Sparkle、Flatpak 一致：最近三个旧版本通过增量包更新，更早的版本下载完整包。重跑同一个版本时先删掉它的旧包再重打；若更新源中已有更新的版本则直接报错退出，不删除任何文件。
- **增量链**：Velopack 拿安装目录 `packages\` 里最新的完整包（已装的版本，或下载好还没装的更新）打补丁，套用所有
  比它新的增量包，不核对第一个是不是从它算的。落后超过三个版本，或者下载好的版本后来从更新源撤掉了，就会把增量包
  套在不对的文件上。所以应用读更新源时，这个完整包的版本不在里面就去掉增量包，下载完整包（`windows.rs` 的
  `deltas_from`）。脚本这边保证更新源里的版本是一条连着的链：最老的那个以外，每个版本都有从前一个算的增量包，这样
  那个版本只要还在更新源里，往后的增量包一个不缺。打包前从最新的版本往下数：最新的要有完整包（新的增量包从它算），
  往下每一个要有上面那个的增量包。上传中途失败会缺这两样，断开处以下的版本就删掉（打印警告），它们的安装下载完整包。
  打包后再核对一遍每一环。版本号只能是 `X.Y.Z`：脚本用 `sort -V` 排，和 Velopack 的 semver 只在没有预发布后缀时一致。
- **签名**：私钥是 `CATMAIL_FEED_KEY` 指的文件，脚本先核对它的公钥就是 `packaging/windows/catmail-feed.pem`（应用
  编进去的那把，`feed.rs` 的测试核对两者一致），签完再验一遍。`--test-key` 用这次运行临时生成的密钥，只能用在新的
  更新源上，装好的应用不认它。
- 脚本还核对更新源列的正好是目录里的包，这个版本排在最前。
- 仓库的 `.gitattributes` 让 `*.sh` 检出时总是 LF：Git for Windows 默认把文本检出成 CRLF，bash 会把行尾的 CR 当成
  命令的一部分，CI 从 `resvg.sh` 里读出的版本也会带上它。
- `--check <feed>`：经 CDN 读回每个通道的更新源和签名，要和本地的一样、用正式的公钥验得过，最新版本的包都在、
  长度对。
- 本地试：vpk 要 .NET SDK（`dotnet tool install` 装进 `target/windows/tools`），签名要 openssl。

## 发布

`.github/workflows/release.yml`：

- 在 main 上手动运行（`gh workflow run release.yml`，可加 `-f version=0.2.0`）就是发布。`version` job
  定版本：不填就是当前版本的下一个 patch；填了就用它（`X.Y.Z`，可带 `v`），必须比当前新，标签不能已存在。
  它用 `packaging/release-notes.py release` 把 `CHANGELOG.md` 里 `## Unreleased` 下面写的说明移到新加的
  `## <版本> - <日期>` 下（`Unreleased` 留着，空的），改 `[workspace.package]` 的 `version`（所有 crate 都继承它），
  `cargo update --workspace` 只更新 `Cargo.lock` 里的工作区 crate，提交 "Release v<版本>"，打附注标签，用 `git push --atomic` 把提交和标签一起推上去：运行期间 main 有新提交
  时两者都不推，重新运行即可。
- 然后从这个标签构建：`ubuntu-22.04` 和 `ubuntu-22.04-arm` 上各一份 CLI tar.gz，`ubuntu-24.04` 和
  `ubuntu-24.04-arm` 上各一份未签名的 Flatpak bundle（先关掉 AppArmor 对非特权 user namespace 的限制，flatpak-builder
  的 bwrap 要用），
  `macos-26` 上一份签名、公证过的磁盘映像和 CLI tar.gz（要用 macOS 26 以上的 SDK 链接，窗口才是新系统的样式），
  以及 Sparkle 的更新包、增量包和 `appcast.xml`，`windows-latest` 和 `windows-11-arm` 上各一份 Windows 的构建
  （`build-windows.sh`）和 CLI zip。所有平台都构建成功后，`flatpak-repo` job 更新 Flatpak 仓库、`macos-feed` job
  更新 macOS 的更新源、`windows-feed` job 更新 Windows 的更新源并打出两个架构的 `Setup.exe`，最后创建 GitHub
  release（附 `SHA256SUMS`）。任何一个
  平台失败都不发布。
- **构建时读的 OAuth 配置**：四个构建步骤（Linux CLI、Flatpak、macOS、Windows）从仓库的 Actions secret
  拿 `CATMAIL_GOOGLE_CLIENT_SECRET`，`catmail-core` 编译时读进去（`option_env!`，见
  [OAuth 登录](oauth.md#应用注册)）。Flatpak 在 flatpak-builder 的沙盒里构建，看不到外面的环境，
  `build-flatpak.sh` 把设了的 `CATMAIL_*_CLIENT_*` 写进它生成的 cargo 配置的 `[env]`。拿不到 secret 的运行
  （来自 fork 的 PR）里它是空串，包里就没有 Google 登录。
- **Flatpak 仓库**（`flatpak-repo` job，`release` environment）：
  - 用 `aws s3 sync` 把 R2 上的仓库整个拉下来（`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_ENDPOINT`，
    一个只能读写 `catmail` bucket 对象的 Account API token），导入 `FLATPAK_GPG_PRIVATE_KEY`，对两个架构的
    bundle 跑 `update-flatpak-repo.sh`，再用 `--check` 经 CDN 检查。
  - 分几遍传回去，客户端任何时候读到的 summary 指向的东西都在，中途失败后重跑也能接上：先传 `config`（没有它，
    重跑拉下来的就不是仓库），再传组成新提交的对象、增量和索引，再传 `refs/`、`summary*`，最后才删修剪掉的。
    R2 不存空目录，拉下来的仓库缺 ostree 要打开的那几个，脚本会补上。
  - 它在创建 release 之前：创建失败时，仓库已经比 release 页面新，重跑失败的 job 就行；反过来仓库没更新、
    release 却发了，才是要避免的。
  - PR 和 `build_only` 也跑它（`--test-key`，空的本地仓库），不碰 R2。
- **Windows 的更新源**（`windows-feed` job，`release` environment，和 `flatpak-repo` 并列）：
  - 用同一个 R2 token 把 `windows/` 整个拉下来，`WINDOWS_FEED_PRIVATE_KEY` 写进临时文件交给
    `CATMAIL_FEED_KEY`，对两个架构的构建跑 `update-windows-feed.sh`，再用 `--check` 经 CDN 检查。
  - 分几遍传回去：先传包，再传签名，再传更新源，最后删掉修剪掉的。更新源列出的包任何时候都在；客户端在两遍
    之间读到对不上的更新源和签名时，验签失败、不提示，下一次检查（六小时后）就好了。中途失败重跑能接上。
  - `Setup.exe` 作为 `dist-windows-setup` 进 release，`.nupkg` 和更新源不进（它们在 R2 上）。
  - `build_only` 用正式的密钥签一个空的本地更新源，不碰 R2，作为 artifact `windows-feed` 上传：放到本地 HTTP
    服务器上，用 `CATMAIL_UPDATE_FEED` 指过去，就能试从这个构建装上的版本往后更新。PR 用 `--test-key`。
- **macOS 的更新源**（`macos-feed` job，`release` environment，和另外两个并列）：
  - 只有手动运行（发布、`build_only`）有更新包：PR 的包没有公证，不出更新。
  - 用同一个 R2 token 把 `macos/` 整个拉下来，对 `macos` job 的 `target/macos/updates/`（artifact
    `macos-updates`）跑 `update-macos-feed.sh`：放进新版本的完整包、增量包和 appcast，留最新三个版本的完整包
    （下一个版本从它们各算一个增量包），删掉更早的和 appcast 不再列的增量包。更新源里有比这次新的版本时失败；
    同一个版本重跑时替换它的包（`macos` job 也重跑时，最老的那个旧版本已经删了，少一个增量包，那个版本下载
    完整包）。再用 `--check` 经 CDN 读回 appcast，要和本地的一样，列的每个包长度都对、都带 `Content-Type`。
  - 分几遍传回去：先传包，再传 appcast，最后删掉修剪掉的。appcast 任何时候列的包都在，中途失败重跑能接上。
  - 增量包另传一遍，指定 `Content-Type: application/octet-stream`：AWS CLI 按扩展名猜类型，不认识 `.delta`
    就不设。没有 `Content-Type` 时 macOS 给下载的文件起名 `Unknown`，Sparkle 按扩展名选解包方式，认不出增量包，
    退回完整包（v0.1.1 从 0.1.0 升级时就是这样，#402）。
  - DMG 照旧进 release，更新包、增量包和 appcast 不进（它们在 R2 上）。
  - `build_only` 不碰 R2，放进一个空的本地更新源，只为跑一遍脚本：它要发布的就是 artifact `macos-updates`。
- `publish` 只取名字以 `dist-` 开头的 artifact：构建 job 的未签名 bundle（`flatpak-build-*`）、macOS 的更新包
  （`macos-updates`）和 Windows 的构建（`windows-build-*`）不会混进 release。
- **增量包的旧版本**：`macos` job 构建前，从 R2 上的 `macos/` 拉下所有 `*-aarch64.app.zip`（更新源只留三个），
  交给 `CATMAIL_DELTA_FROM`。挑哪几个由更新源留几个决定，只在 `update-macos-feed.sh` 里。
- **release notes** 是手写的：发布前写在 `CHANGELOG.md` 的 `## Unreleased` 下（Markdown，到下一个 `## `
  标题为止）。`version` job 在推送之前取出来，同一份既是 release 页面的说明，也嵌进 macOS 的 appcast 和
  Windows 的更新源，在更新窗口里显示；Flatpak 的元数据构建时从 changelog 转成 AppStream 的标记，GNOME
  Software 显示。`Unreleased` 下是空的就在推送前失败，什么都不留下：发布总要有说明。
  不用 GitHub 的 generate-notes：它列的是这期间所有 PR 的标题，大半是 CI、文档、重构这些和用户无关的。
- **changelog 的格式**由 `packaging/release-notes.py` 一处解析和检查（本地也能跑）：第一节是 `Unreleased`，
  之后是 `## X.Y.Z - YYYY-MM-DD`，新的在前；最新的版本就是工作区的版本。AppStream 只有段落、列表和其中的
  `<em>`、`<code>`，所以说明只能用段落、一层 `- ` 列表、行内代码、强调和链接（只留文字）；标题、引用、
  代码块、嵌套列表、`*`/数字列表这些，脚本报错，而不是让 GNOME Software 原样显示 Markdown。`version` job
  每次运行都先 `check`，改了 `CHANGELOG.md` 的 PR 也会跑这个 workflow（只检查，不构建），所以写错的格式在
  写它的 PR 里就失败，而不是等到发布。
- 说明经 `version` job 的输出传给 `macos`、`windows-feed` 和 `publish`：三个 job 拿到的是同一份。
- release 不是 draft 也不是 prerelease，并标成 latest：网站下载页的链接 `releases/latest` 指向它。
- 全在一次运行里：用 GITHUB_TOKEN 推的标签不会触发别的 workflow，所以不能靠"推标签触发构建"。也就没有
  按标签触发的入口，手动推的标签不会发布。
- 先打标签再构建，包是从发布的那个提交构建的，日志里的 commit 就是它，不带 `-dirty`。代价是构建失败时
  标签已经在了而没有 release：偶发的失败重跑失败的 job（版本 job 的输出会保留），代码的问题就发下一个版本。
- 推到 main 依赖 main 没有禁止 Actions 推送的保护规则；以后开启分支保护时要允许 `github-actions[bot]`。
- 改动 `packaging/`、`crates/catmail-gui/build.rs` 或这个 workflow 的 PR 也构建（用当前版本，不打标签），只作为
  artifact 上传，用来在合并前检查打包。只构建改到的平台（`version` job 的 Platforms 一步按 PR 的文件列表定）：
  `packaging/linux/` 是 Linux 的 CLI、Flatpak 和仓库，`packaging/macos/` 是 macOS；`packaging/windows/` 和
  `build.rs` 是 Windows 的构建和更新源，两个平台共用的 `packaging/resvg.sh` 是 macOS 和 Windows。改了这个 workflow 就全都构建。`flatpak-repo`、`macos-feed`、`windows-feed` 照样排在所有构建之后，没跑的平台
  算跳过，不算失败；任何一个失败它们都不跑。手动运行（发布、`build_only`）总是全部构建。PR 拿不到签名的 secrets，macOS 的包是 ad hoc 签名、没有公证的，两个更新源用临时密钥签。
- 手动运行时勾上 `build_only`（`gh workflow run release.yml --ref <分支> -f build_only=true`）只构建：
  任何分支都行，用当前版本，不改版本、不打标签、不发布，包作为 artifact 上传。和 PR 走同一条路径；
  同时填了 `version` 会报错。它有自己的 concurrency 组，不会排在发布后面，也不会顶掉排队中的发布。
  macOS 的包照样签名、公证，也出更新包、增量包和 appcast（下载地址是 R2 上的更新源，没发布时那里没有），
  用来在发布前看 appcast 对不对；配合 `CATMAIL_UPDATE_FEED` 试升级时，把 artifact `macos-updates` 放到那个更新源，
  appcast 里的下载地址换成它的（EdDSA 签名是包的，换地址不影响）。本地没有签名身份时，要一个能分发的包就用它。

## 网站

`website/`：项目网站，首页、下载、安装指南、使用指南、隐私政策和使用条款（#448），部署在 `https://catmail.yangkx.net/`。
Google 的受限权限审核要求首页和隐私政策放在已验证的域名下（见 [OAuth 登录](oauth.md#google)），所以英文是主语言，
放在根路径；简体中文、繁体中文和日语翻译分别放在 `/zh-cn/`、`/zh-tw/`、`/ja/` 下，与英文不一致时以英文为准。
安装和使用说明只写在网站上（使用指南：设置、主题、快捷键、命令行、AI 智能体、数据存放位置、常见问题），README 的“使用”一节只放
链接，免得两份越写越不一样。改了这些说明里写到的行为（界面上的名称、命令的选项），同一个 PR 里改网站。

- **Astro + Starlight**，不用 nsh 的 web 目标：nsh 打出的是单页应用，HTML 是空的，下载 wasm 后由引擎在浏览器里
  生成 DOM，搜索引擎看不到正文，关掉 JS 就是空白页。Starlight 自带文档侧栏、Pagefind 站内搜索、多语言和 sitemap。
  页面都是 `website/src/content/docs/` 下的 Markdown/MDX，首页用 Starlight 的 `splash` 模板并覆写了页头、Hero、页脚
  和两个下拉菜单（主题、语言）；分页用 Starlight 自己的，只在 `theme.css` 里改样式。文字都按语言放在内容里，组件只管排版：
  首页和下载页的文案是各语言 `index.mdx` / `download.mdx` 的 frontmatter（`landing`、`downloads`，结构在
  `content.config.ts` 里校验），导航、页脚这些界面文字在 `src/content/i18n/<lang>.json`（Starlight 的 UI 翻译，
  用 `Astro.locals.t` 取）。语言列表只在 `src/lib/locales.mjs` 一处，`astro.config.mjs` 和语言菜单都读它。图标直接读
  `catmail-frontend/assets/app-icon/`（`catmail-light.svg` / `catmail-dark.svg` 随页面主题切换，`public/favicon.svg` 指向 `catmail.svg`），不另存副本；视觉配色从应用图标的暖白信封、橘色猫爪与深松石色派生（`theme.css`）。
- **和更新源共用主机名**：`catmail.yangkx.net` 绑在 R2 bucket `catmail` 上，已经发布的版本会一直从
  `/flatpak/`、`/macos/`、`/windows/` 取更新，这三个路径要一直由 R2 提供。网站是一个只有静态资源的 Worker
  （`catmail-website`，`wrangler.jsonc`），路由在 Cloudflare 控制台里手动配：这三个路径各一条不挂 Worker 的路由，
  其余（`catmail.yangkx.net/*`）指向网站。Pages 的自定义域名要占用整个主机名，所以不用 Pages。
- **部署不碰路由**：`wrangler.jsonc` 里不写 `routes`，wrangler 只发布配置里列出的路由，控制台里配的不会被改掉或删掉。
  部署的 token 只有账户的 Workers Scripts 编辑权限，没有 zone 的权限，改不了路由和缓存规则。
  `workers_dev` 开着：部署后先在 workers.dev 的地址上看。
- **CI**（`.github/workflows/website.yml`）：一个 job，`npm audit`、`astro check`、构建；在 main 上接着用 `website`
  environment 里的 `CLOUDFLARE_API_TOKEN`、`CLOUDFLARE_ACCOUNT_ID` 执行 `wrangler deploy`，不再另开 job 重装依赖。
- **依赖**：npm，`package-lock.json` 锁定版本，Dependabot 每周检查（`cargo deny` 管不到它们）。`overrides` 把 wrangler 的
  miniflare 锁定的 `ws` 升到修复了 GHSA-37g9-w4hg-h9qr 的 8.23.1；miniflare 自己升级后去掉。
- `public/.well-known/microsoft-identity-association.json`：Entra 应用注册的发布者域名（`catmail.yangkx.net`）的验证文件，
  列着 `catmail-core` 的 `MICROSOFT_CLIENT_ID`，换 client id 时一起改（见 [OAuth 登录](oauth.md#microsoft)）。
- **面向搜索引擎、AI 回答引擎与链接预览的配置**：
  - 各语言首页在 frontmatter 的 `head` 中单独指定 `<title>`，避免套用 Starlight 默认的"页面标题 | 站名"格式生成 `catmail | catmail`。
  - `src/routeData.ts`（Starlight 的 `routeMiddleware`）自动为每页注入分享图（截取对应语言首页截图的上方区域，用 `getImage` 裁成 1200×630，截图更新时分享图随之更新而不另存副本）以及指向 `/llms.txt` 的 `<link rel="alternate" type="text/plain">`；在首页上把 `og:title` 替换为首页标题，并注入 `SoftwareApplication` / `SoftwareSourceCode` 结构化数据（`featureList` 直接从当页 `landing.features.items` 生成）；在非 404 的文档页注入 `BreadcrumbList`，并在常见问题页从 Markdown 正文自动提取 `FAQPage`、在安装与使用指南页注入 `TechArticle`。
  - `src/pages/llms.txt.ts` 与 `src/pages/llms-full.txt.ts`（共用 `src/lib/llms.ts`）在构建时从英文 `docs` 集合动态生成 `/llms.txt`（结构化索引与核心事实）与 `/llms-full.txt`（完整纯 Markdown 文档汇总，含首页与下载页 frontmatter 渲染及绝对链接重写），保证与文档内容单一事实源同步。
  - `public/robots.txt` 明确指向站点地图（如果没有该文件，Cloudflare 会返回其默认托管的内容信号注释文件）。
- 下载页只链接 `releases/latest`，不显示版本号：最新版本在 GitHub 上看（#448 第 3 步决定不做）。
