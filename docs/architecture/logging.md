# 日志

[← 架构](../architecture.md)

`catmail_core::logging`。两个前端在 `main` 一开始调 `logging::init`，装两层输出：

- stderr：按 `RUST_LOG`，默认只有 warn，和以前一样。
- 数据目录下的 `logs/catmail.log`：按 `CATMAIL_LOG`，默认 warn 加上引擎各 crate（core、proto、store）
  的 info，再加上前端自己的那部分：GUI 是 `catmail_gui`、`catmail_frontend` 和 `catmail_mcp`（`LOG_FILTER`），
  CLI 是 `catmail` 和 `catmail_mcp`。`catmail_frontend` 里有常驻时回收内存（trim 前后的 RSS）这一条。

全局 subscriber 由前端显式调 `init` 来装，core 自己从不装：测试在一个进程里开很多引擎。

## 同一时间只有一个进程写

`logging::write_file(&config, frontend)` 打开文件之前先锁住旁边的 `logs/lock`，并且一直持有到进程结束，
所以同一时间只有一个进程在写、在轮转。锁被别的进程占着时什么也不做，事件只到 stderr。GUI 和 CLI 写的是
同一个文件，同一条时间线；每次启动都从下面的文件头开始。

这把锁不用数据目录的锁：引擎打开失败时，数据目录的锁会被放掉，GUI 却还开着、照样在写日志，这时候日志
最有用；另一方面，CLI 也就不必为了写日志先去抢数据目录的锁。

- GUI 在单实例抢到数据目录（`Claim::First`）之后打开。只是把请求交给已在运行的实例的那次启动不写。
- CLI 在打开引擎之前打开。GUI 正在运行时拿不到锁，而引擎反正也打不开，会报"quit it first"。
- 打开文件前先像引擎那样创建数据目录，并检查目录归属当前用户（`config::create_data_dir`）。因为此时 CLI 还没打开引擎，首次运行时数据目录可能还不存在；如果不检查归属，别人可能在目录里放符号链接把日志引向别处。归属检查失败就不写日志文件，由随后打开引擎的步骤报错。其中“其他用户能列出数据目录”的 warn 只在 `Config::prepare_data_dir` 里打，避免两处建目录时重复告警；也不放在 `Config::lock` 里，以免单实例交接循环等锁时反复刷日志。
- 打开文件之前的事件（比如单实例交接时的警告）只到 stderr。

## 文件头

每次启动先写两行，发行之后用户发来日志时，不用再追问是哪个版本、跑在什么环境上：

```
INFO catmail_core::logging: started frontend="gui" version="0.1.0" commit="ba094a636c17" profile="release" target="x86_64-unknown-linux-gnu" rustc="rustc 1.98.1 (…)" pid=…
INFO catmail_core::logging: running on os="NixOS 26.11 (Zokor)" kernel="7.2.11-zen1" session="wayland niri" locale="zh_SG.UTF-8" cpus=16 utc_offset=+08 data_dir=~/.local/share/catmail
```

- 版本信息由 `catmail-core/build.rs` 在构建时取得（`version.rs`）：commit 用
  `git describe --always --dirty` 取，有未提交的改动就带上 `-dirty`。
  - 只有 release 构建才去查 git。commit 是编进引擎的，开发时如果每次提交都要重新编译引擎和上面所有
    crate，代价太大；debug 构建因此记为 `unknown`。
  - 没有 `.git` 的构建（源码包、Nix 打包）由打包方设置 `CATMAIL_COMMIT`。
  - build script 只在 HEAD 或分支变化时重新运行，不监听 index；调用 git 时带 `--no-optional-locks`，以免 git
    刷新 index、反过来让 build script 再跑一遍。所以只改了文件时，`-dirty` 可能滞后。
  - `catmail --version` 显示 `catmail_core::VERSION`（`0.1.0 (commit)`），文件头里的是同一个。
- 运行环境（`system.rs`）尽量读文件，启动时不起别的进程：Linux 读 `/etc/os-release` 和
  `/proc/sys/kernel/osrelease`，macOS 读 `SystemVersion.plist`；只有 Windows 起一次 `cmd /c ver`（带
  `CREATE_NO_WINDOW`，GUI 不会闪出控制台）。没有用 `os_info`：它在 Linux 上要起 `lsb_release`、`uname`、
  `getconf` 三个进程，还会带进 `nix`、`objc2`、windows-sys 这些依赖。
- 会话（`XDG_SESSION_TYPE` 加 `XDG_CURRENT_DESKTOP`）和 locale 决定了窗口、托盘、通知和字体最容易出问题的
  地方。文件里的时间是 UTC，`utc_offset` 用来对上用户说的本地时间。
- 不记主机名、用户名。家目录在写文件时统一换成 `~`（`LogFile::write`），所有日志行和 panic 都一样，
  不用每个打日志的地方自己记着处理。

## 写什么

日志点只放在低频的关键路径上：

- 引擎：打开数据目录、每次 IMAP 登录（主机、耗时）、完整同步的汇总（文件夹数、失败数、增删改、
  UIDVALIDITY 重建、耗时）、重放本地改动、已发送和已存入 Sent、IDLE 连接和复用连接断开、睡眠唤醒，
  以及原有的各种 warn。每次 INBOX 同步不记，太频繁。
- 连接问题的出现、变化和恢复（`Engine::report`）：只在前端显示的账户状态变化时记一行，不是每次尝试都记。
  "服务器又能连上了"也在这里记。用户报告的往往就是他们看到的这个状态。
- 连接池（`pool.rs`，复用连接的规则在 `connection.rs`）：info 只记解释"为什么又登录了一次"的少见事件，keepalive 发现连接已断开（错误、
  NOOP 耗时、连接年龄），丢掉睡前建立的连接，删除账户时关掉的连接数。取用、放回、放不下，以及每次
  keepalive 的 NOOP 往返记在 debug：每条池连接每 4 分钟一次，默认不进文件，排查时用 `CATMAIL_LOG`
  打开（如 `CATMAIL_LOG=info,catmail_core::engine::pool=debug`）。后台同步在两次检查之间的 NOOP 走同一个
  `pool::ping`，记法相同，`whose` 字段区分是池里的连接（`pooled`）还是后台同步的（`background sync`）。
- 按需从服务器取东西（`body::on_server`，正文和附件都走这里）：拿到连接、EXAMINE、FETCH 各用了多久。打开一封
  没下载的邮件慢时，靠它看出慢在哪一步。复用的文件夹 FETCH 落空、重新打开它时另记一行。
- **问服务器的搜索**（`search.rs`，见[问服务器](storage.md#问服务器)）：
  - **每次搜索每个账户打一行 info（`searched the server`）**：记录搜了几个文件夹（及总文件夹数）、服务器命中数（`matched`，无论正文是否在本地）、新补到几封（`found`）、使用的语法（`TextSearch`：`Keys` 即 `TEXT`、`GmRaw`、`QqMail`，不支持文本搜索的记为 `Unsupported`）、是否带 `CHARSET UTF-8`、搜索词数（不记录词内容本身）、实际 `EXAMINE` 了几个文件夹（`opened`，连接上已选中的不重复 `EXAMINE`）、`EXAMINE` 与 `SEARCH` 各自的总耗时、是否被放弃以及出错信息。若 `matched` 为 0 而本地明明有对应正文，说明服务器不支持此类搜索（如中文不按子串匹配）；若 `matched` 很大而 `found` 为 0，则说明命中的正文早已全部在本地。
  - **不支持或拒绝搜索时另记一行**：服务器拒绝搜索时，记录带有服务器原话的日志；若拒绝 `CHARSET UTF-8`（`BADCHARSET`），记一行 `the server only searches ASCII text`，此后不再向它发非 ASCII 查询；若服务器根本不能按文字搜索（如 Coremail，或无视关键词直接命中全部邮件），记一行 `the server can't search text`，此后不再向它询问。
  - **Debug 与失败记录**：每个文件夹的命中数、两段耗时、跳过的文件夹（如 UIDVALIDITY 变更或打不开）以及因登录被拒、超限而跳过的账户，均记在 debug 级别（可用 `CATMAIL_LOG=info,catmail_core::search=debug` 开启）。提前建连失败记一行 info（成功则记常规的 `logged in to IMAP`）；GUI 发起搜索或提前建连失败时记一行 warn。
- 退出：GUI 退出时记一行 `quitting reason=…`，退出被取消时记 `quit called off`（见[后台运行](background.md#退出)），
  `MailClient::shut_down` 记 `shutting down the engine`，引擎关闭时 core 记 `engine closed`；`catmail watch` 和 `catmail serve` 被 Ctrl+C 或 SIGTERM 中断时记 `interrupted; stopping`。日志停在别处，
  就是进程被杀或崩溃了。
- GUI：打不开邮件、附件、图片缓存时的错误（warn）；主窗口开关、进入常驻、trim 前后的 RSS
  （见[后台运行](background.md#引擎属于应用不属于窗口)）。
- 自更新：检查、下载、安装各步，见下面的[更新](#更新)。
- panic 连同 backtrace 直接写进文件，不经过 `tracing`，以免 `tracing` 自己 panic 时又回到这里。

不记密码和邮件内容。错误信息会引用服务器的原话，账户相关的问题里可能出现邮箱地址，所以文件和目录与
数据目录里的其他文件一样只有本用户可读（0600 / 0700）。

## 更新

用户报告更新的问题（检查不到、下载失败、装不上、下了完整包而不是增量包）时，靠这个文件看出走到了哪一步，
不用再让用户另外导日志。文件头有版本，升级以后的那次启动是不是新版本一看就知道。

- **Linux**（Flatpak portal，`system/update/linux.rs`）：开始监听、portal 离开和重新监听、portal 找到的更新
  （commit）、开始安装、安装结束（`Progress`，失败时带错误）、重启到新版本（pid）和失败。
- **Windows**（Velopack，`system/update/windows.rs`；`velopack=info` 也进文件）：
  - 检查失败（包括验签失败）；找到的更新：版本、是否已经下载、增量包的基准版本（`base`）和个数（`deltas`，
    没有 `base`、`deltas=0` 就是完整包）。已有的完整包版本不在更新源里、只能下完整包时另记一行。撤回。
  - 下载成功或失败，带耗时（`took`）；增量包打不上、退回完整包是 Velopack 自己记的（`Falling back to full update`）。
  - 启动时安装已下载的；`Update.exe` 装完起来的那次记 `Update.exe installed this version and started it`。
    Velopack 的 `on_restarted` 在文件打开之前，所以这一行等文件打开以后（`install_downloaded`）再记。
  - **`Update.exe` 钩子进程**：安装、更新、卸载期间拉起的钩子进程（首个参数为 Velopack 四个 `--veloapp-…` 之一）在 `launching` 阶段就会退出，比平常打开日志文件更早。为了留住这些记录，钩子进程会先打开日志文件再交给 Velopack——此时通常没有其他实例拿着锁；唯独旧版本的 `--veloapp-obsolete` 会在 `Update.exe` 结束旧应用前运行，由于应用仍持有锁，该次记录照旧只输出到 stderr。钩子进程写入的文件里包含文件头、Velopack 的 `Running with args`、`Fast callback hook triggered` 以及卸载清理警告；这类进程正常退出时不经过 `quitting`，不要误判为崩溃。
  - **常规启动早期日志**：正常启动时，Velopack 在 `launching` 阶段输出的几行信息（启动参数、AUMID、清理旧完整包）发生在打开日志文件之前，因此只到 stderr。
- **macOS**（Sparkle，`shell/appkit/updater/delegate.rs`）：由于 Sparkle 自身只写系统日志，updater delegate 会在各个回调里主动往应用日志写一行记录：
  - **检查与选择**：读到更新源（条目数）；找到更新（版本号，以及 `delta` 标识是否为增量包）；无更新及原因（已是最新、系统太旧等，并附更新源里的最新版本）；用户的操作选择（install、later、skip）。
  - **下载、安装与收尾**：开始下载（同样带 `delta`；若增量包下载失败或打补丁失败，Sparkle 会自动退回完整包并再记一行 `delta=false`）；完整包下载失败；开始安装；重启；中止（含 `NSError` 的 domain、code 和描述，前面已记过“无更新”的不再重复）；单轮检查结束（检查类型及出错时的 code）。
  - **增量包判定依据**：日志里的增量标记看的是 Sparkle 选中的那一项（`SUAppcastItem.isDeltaUpdate`）。只有当更新源里存在从当前版本出发的增量包，且本机校验通过（`Sparkle.framework` 的权限和大小未被修改）时，找到和下载的才会是增量更新项。

### 在这个文件之外的

下面两处是别的进程写的，不搬进来，排查时让用户一起发：

- macOS：应用退出以后才运行的安装程序（Sparkle 的 `Autoupdate`）的过程和失败只在系统日志里，几天后就没了。
  导出：

  ```sh
  log show --predicate 'subsystem == "org.sparkle-project.Sparkle"' --last 1d
  ```

- Windows：`Update.exe` 替换 `current\`、失败回滚、启动新版本的记录在它自己的文件里，
  `%LOCALAPPDATA%\velopack\velopack_catmail.log`（Velopack 的 `default_logfile_path`，文件名里是包 id `catmail`）。
  ⚠️ 这是按 Velopack 的源码写的，还没在装好的 Windows 上看过。

## 文件

- 按大小轮转：超过 8 MiB 时改名为 `catmail.1.log`（覆盖上一个），再从头写，两个文件合计约 16 MiB。
  常驻的应用可能一跑几周，按日期轮转没有上限，所以没有用只按时间轮转的 `tracing-appender`。
- Windows 上改名前先关掉文件。改名失败（别的程序开着它）时就地清空重写。
- 每个事件一次写，不带缓冲：崩溃前的最后几行最有用。
