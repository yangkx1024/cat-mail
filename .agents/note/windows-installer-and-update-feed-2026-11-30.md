# Windows 的安装包和更新源

- 日期：2026-11-30
- 类型：功能
- Issue：#422 第 4、5 步（含第 3 步挪过来的 exe 图标）

## 背景

应用内更新（#423）已经能读签名的更新源、下载、重启安装，但还没有安装包，发布流程也不出 Windows 的东西。这一步补上：
构建、`Setup.exe`、R2 上的更新源（含增量包），以及 release 里的 Windows CLI。

## 决策

- **两个脚本，分法和 Linux 一样**：`build-windows.sh` 在各架构的 Windows runner 上构建（exe 要 MSVC、rc.exe）；
  `update-windows-feed.sh` 拿两个架构的构建打包、签名，在 Linux 上跑：
  - 本地试过，vpk 在 Linux 上能打 Windows 的包（`[win]`）。`Setup.exe` 的图标和版本信息都在，Velopack 应用的检查也过了。
  - 和 `flatpak-repo` 一样，在 `ubuntu-24.04` 上用 `aws s3`、openssl，本地也能整个跑一遍。
  - 以后加 Authenticode 签名，vpk 的 `--signTemplate` / `--azureTrustedSignFile` 在 `[win]` 下也有。
  - 安装包和更新源在同一次 `vpk pack` 里出：`Setup.exe` 里装的就是那个完整包。
- **整个 `windows/` 拉下来**，不是计划里的"只拉 feed 和最新的完整包"：实测 vpk 不合并原来的
  `releases.<通道>.json`，而是按目录里有的包重写，缺的版本会从 feed 里消失。保留最新四个版本：打包前删掉更早的包，
  上传后 `sync --delete`。
- **增量链的保护放在应用里**（`deltas_from`）：Velopack 拿 `packages\` 里最新的完整包打补丁，套用所有比它新的增量包，
  不核对第一个是从它算的；增量包里没变的文件只是空的 `.diff`、`.shasum`，沿用本地的旧文件。那个完整包的版本不在 feed
  里（落后太多，或下载好的版本被撤掉了），就去掉增量包、下完整包。比的是这个包，不是已装的版本：两者在下载好还没装时
  不同。脚本保证 feed 是一条连着的链，所以版本还在 feed 里，往后的增量包一个不缺：review 指出上传中途失败会留下没有
  增量包（或没有完整包）的版本，再打下一个版本时链就断了，留在断开处下面的版本会把后面的增量包套错（review 复现了：
  补丁成功，留着旧文件）。打包前从最新往下数，最新的要有完整包，往下每个要有上面那个的增量包，断开处以下的删掉；打包后
  再核对每一环。也考虑过只让应用回退，但应用不知道增量包从哪个版本算，判断不了链断没断。版本只能是 `X.Y.Z`，
  `sort -V` 和 semver 才一致。
- **`*.sh` 检出总是 LF**（`.gitattributes`，review 指出）：Git for Windows 默认检出 CRLF，bash 读到行尾的 CR 会出错，
  CI 从 `resvg.sh` 读出的版本也会带上它。
- **`--target` 构建**：`RUSTFLAGS` 只加在目标上，构建脚本和过程宏不带它，产物在 `target/<目标>/`，和平常的 release
  构建互不顶掉。图标字节没变就不重写，不触发 exe 重编。
- **C 运行库静态链接**：不用 vcredist（Velopack 能装，但要管理员权限）。WebView2 的 loader 本来就是静态的（交叉编译的
  exe 不导入 `WebView2Loader.dll`）。脚本用 rustup 的 llvm-objdump 检查导入的 DLL 都是 Windows 自带的。
- **图标**：resvg 画 PNG，版本和安装放在 macOS 和 Windows 共用的 `packaging/resvg.sh`（起初 Windows 直接读
  `build-dmg.sh` 里的版本，一个平台读另一个平台的脚本，拆了出来；发布者同理，Windows 的脚本自己写一份，测试核对它和
  AppStream 的开发者一致），bash 拼 `.ico`（十个尺寸，16–256），不另外引入 ImageMagick 或
  Python。考虑过复用 `app_icon` 的 Rust 代码（frontend 的 example，或 build.rs 自己画）：example 要把 dev-dependencies
  都编一遍，build.rs 的 build-dependency 不能只限 Windows，Linux、macOS 的构建也要编 resvg。exe 的资源用
  `winresource`（不开 toml）：依赖只有 version_check，MSVC 和 MinGW 都行，会找 arm64 主机上的 rc.exe，还从 Cargo
  生成 VERSIONINFO。没选 embed-resource：依赖多（toml、vswhom、winreg），VERSIONINFO 要自己写 `.rc`。图标组用 id 1：
  nsh 的窗口类 `LoadIconW(hinstance, 1)` 读它。开发构建只编版本信息。
- `FileDescription` 设成 `catmail`：任务管理器显示它，默认会是 crate 名 `catmail-gui`。
- 公钥另存一份 `packaging/windows/catmail-feed.pem`，脚本拿它核对私钥、验签。`feed.rs` 的测试核对它和编进应用的
  `KEY` 一致，以及脚本里的地址就是 `URL`。`tests/packaging.rs` 核对 `--aumid` 是 `APP_ID`。
- `build_only` 用正式密钥签一个空的本地 feed，作为 artifact 上传，配合 `CATMAIL_UPDATE_FEED` 试升级。应用只认正式
  密钥，试升级只能这样拿到 feed。PR 用临时密钥。
- `flatpak-repo` 的 `needs` 也加上 `windows`：任何一个平台失败，两个更新源都不动。

## 方案

- `crates/catmail-gui/build.rs`、根 `Cargo.toml` 的 `winresource`（catmail-gui 的 build-dependency）。
- `packaging/windows/build-windows.sh`、`update-windows-feed.sh`、`catmail-feed.pem`。
- `catmail-frontend/src/system/update/windows.rs`：`Signed::get_release_feed` 经过 `deltas_from`。
- `.github/workflows/release.yml`：`windows`（矩阵 `windows-latest`、`windows-11-arm`）、`windows-feed`；`publish` 的
  `needs`。
- 文档：packaging.md「Windows」的构建、安装包和更新源两节和「发布」，background.md，gui.md，README 的 Windows 安装说明和
  里程碑，ROADMAP。
- 验证：
  - mingw 交叉编译带图标的 exe，wrestool 看到图标组 1 和版本信息。
  - 本地用 vpk 1.3.39 连打 0.1.0–0.1.5 六个版本：最后只剩 0.1.2–0.1.5，每个版本都有增量包，签名验得过。同一版本重跑
    能重打；旧版本、私钥不对、`--test-key` 用在已有的 feed 上都失败。`--check` 对着本地 HTTP 服务器通过，feed 改了就
    失败。
  - wine 里跑 update 的测试（含新的 `deltas_are_taken_only_from_a_package_the_feed_has`，对着假安装的 `packages\` 走 Velopack 的检查），Linux 上 fmt、clippy、全部测试、
    `cargo deny`，Windows 交叉 clippy，三个平台的 deslop，actionlint。
  - `build-windows.sh` 只能在 Windows runner 上跑，PR 的 CI 是它第一次运行。真机安装、更新、卸载还没做（#422「要验证的」）。
