# nsh 钉到 main，去掉上游已修好的绕开

- 日期：2026-11-30
- 类型：重构

## 背景

我们报给 nsh 的几个问题在 main 上修好了，0.7.2 里还没有：Flatpak 里托盘的总线名（longbridge/nsh#3681）、
Linux 托盘跟着系统亮暗重涂（#3685）、Linux 新开窗口的菜单配色（#3679）、macOS 列表滚到开头被截住后顶上空一块
（#3235）。另外 #418 的 cargo deny 因 RUSTSEC-2026-0620（curve25519-dalek 4.1.3 的 AVX-512 后端）失败。

## 决策

- nsh 用 git 依赖钉在 main 的 commit `6d53bda`，`deny.toml` 的 `allow-git` 放行 longbridge/nsh；有包含这些修复的
  release 后回到 crates.io。
- RUSTSEC-2026-0620 在 nsh main 上仍在：nsh-updater 还用 ed25519-dalek 2（只能配 curve25519-dalek 4，修复只在
  5.1）。main 上 nsh-core 的 updater 已是可选的，应用不再链接它；只有 nsh-testing（窗口测试）打开它。4.x 的
  AVX-512 后端只在 nightly 上编译，我们用 stable，所以在 `deny.toml` 里带理由忽略，nsh 换到 ed25519-dalek 3 后去掉。
  nsh main 不再用 ttf-parser，RUSTSEC-2026-0192 的忽略一起去掉。
- `list::hold` 只去掉停在第一行时的纯偏移（#3235）；每帧按同样目标再滚的那部分原因没查实，留着，要在 Mac 上
  试过才删。

## 方案

- `Cargo.toml`、`Cargo.lock`、`deny.toml`；vendored 的 nsh skills 换成这个 commit 的（两处 TSX/工具文档的改动）。
- 删 `system/tray/linux.rs`（#3685：nsh 在 portal 的 `color-scheme` 变化和启动时晚到的回复后自己重涂）。
- Flatpak manifest 去掉 `--own-name=org.kde.StatusNotifierItem-2-1`（#3681：沙箱里 nsh 用连接的唯一名注册）。
- `shell/gtk.rs` 去掉 `follow_scheme`（#3679：nsh 开窗口时就给根视图加配色类）。
- `mailbox/list/mod.rs` 的 `hold` 去掉 `scroll_to_offset`（#3235）。
- 文档：`gui.md` 的"升级 nsh 时核对"、`background.md`、`packaging.md`、ROADMAP 里对应的 ⚠️。
- 验证：Linux 上 fmt、clippy、全部测试、cargo deny；macOS、Windows 目标交叉 clippy。托盘、菜单配色、列表滚动
  要在真机上看。
