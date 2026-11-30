# macOS 的更新源搬到 R2

- 日期：2026-11-30
- 类型：重构

## 背景

Flatpak 仓库和 Windows 的更新源都在 R2 上（`catmail.yangkx.net/flatpak/`、`/windows/`），只有 macOS 的
appcast 还是 `catmail.yangkx.net/appcast.xml` 由 Cloudflare 302 转发到 GitHub 的 `releases/latest/download/`，
更新包、增量包也在 release 里，算增量包时还要从 GitHub release 里找旧版本的 zip。三个平台的更新统一放 R2，
一起管。还没有发过 release，没有装好的 app 写死了旧地址，可以直接换。

## 决策

- **地址换成 `https://catmail.yangkx.net/macos/appcast.xml`**，不保留 `/appcast.xml` 只换成 R2 上的文件：
  和 `flatpak/`、`windows/` 一样一个平台一个目录，Cloudflare 一条 Cache Rule（`/macos/` 不缓存）就够。
  转发规则删掉。
- **下载地址前缀从 `SUFeedURL` 推出来**（它所在的目录），不在 workflow 里再写一遍。`CATMAIL_UPDATE_URL`
  去掉了：没人设它，设了也过不了 `update-macos-feed.sh` 的检查；在别处试更新就改 appcast 里的地址。
  `update-macos-feed.sh` 也从 `Info.plist` 读地址，只有一处写死。
- **appcast 仍然只留这个版本的一条**：原来的理由（旧条目会指到这次 release 下面）没有了，但 Sparkle 只看
  最新的那条，旧 zip 只是用来算增量包的，没必要列。
- **单独一个 `macos-feed` job 上传**，不在 `macos` job 里传：和 `flatpak-repo`、`windows-feed` 一样等所有平台
  都构建成功、在创建 release 之前才动 R2，任何一个平台失败都不发布。脚本在 Linux 上跑，不占 macOS 机器。
- **更新源留最新三个版本的完整包，下一个版本从它们各算一个增量包**：前三个版本走增量，和另外两个平台一样。
  留几个只在 `update-macos-feed.sh` 里；`macos` job 把 R2 上的 zip 全拉下来，`build-dmg.sh` 跳过这次和更新的
  版本。原来 workflow 里另有"挑三个"的逻辑，和脚本的保留个数是两处，改一处容易忘另一处。代价是 `macos` job
  对一个已经上传过的版本重跑时，最老的旧版本已经删了，少一个增量包；发布时重跑全部 job 本来就不行（标签已在）。
  增量包只留 appcast 列的（最新版本的）：旧的没人引用了。
- **`macos` job 从 R2 拉旧版本的 zip**，不再查 GitHub release。它本来就在 `release` environment 里，加上
  `R2_*` 就行；`macos-26` 的镜像带 AWS CLI。R2 要的 `AWS_*` 设置挪到 workflow 顶层，四个 job 共用一份。
- DMG 照旧放 GitHub release，和 Windows 的 `Setup.exe`、Flatpak bundle 一样：release 放安装包，R2 放更新。

## 方案

- `packaging/macos/Info.plist`：`SUFeedURL` 改成 `/macos/appcast.xml`。
- `packaging/macos/build-dmg.sh`：下载地址用 `SUFeedURL` 所在的目录；`CATMAIL_DELTA_FROM` 里不比这次旧的跳过。
- 新增 `packaging/macos/update-macos-feed.sh <feed> <updates>`：核对 `target/macos/updates/` 的 appcast 正好列着
  里面的包、都在更新源的地址下，更新源里没有更新的版本，再放进本地副本、修剪旧的；`--check <feed>` 经 CDN
  读回 appcast，要和本地的一样，列的每个包长度都对。
- `.github/workflows/release.yml`：`macos` job 的 Older versions 改从 R2 拉，更新包作为 artifact
  `macos-updates`（不进 release）；新增 `macos-feed` job（分三遍上传：包、appcast、删除；`build_only` 不碰 R2，
  只在空的本地更新源上跑一遍脚本）；`publish` 等它，去掉读转发的检查。
- `docs/architecture/packaging.md` 跟着改。
- 验证：用假的 `updates` 目录连续加 0.1.0 到 0.1.6，确认留三个完整包、只留最新版本的增量包，重跑同一版本
  替换，旧版本、多余的文件、地址不对的 appcast 都失败；actionlint 和 shellcheck 通过。真正的上传和
  `--check` 要等第一次发布。
- 要在 Cloudflare 上手动做：加一条 `/macos/` 一律不缓存的 Cache Rule，删掉 `/appcast.xml` 的转发规则。
