# 把网站截图的工具放进仓库

- 日期：2027-01-02
- 类型：功能

## 背景

网站首页的十六张应用截图（八种语言，浅色、深色各一张）是用一套脚本截的，但脚本一直放在临时目录里，不在仓库。临时目录一清，下次改了界面想重截，就得从头再搭一遍。脚本里还写死了一台机器上的路径，换个地方跑不了。

## 决策

- **假服务器做成 `catmail-testkit` 的 example，不单独建 crate。** 原来它是仓库外的一个小 crate，用路径依赖 `catmail-testkit`。放在仓库外，`FakeImap`、`FakeMailbox` 改了接口也没人知道它坏了。做成 example 后，CI 的 `clippy --all-targets` 每次都编译它。
- **脚本放在 `website/screenshots/`。** 它只为网站产出图片，和 `website/src/assets/screenshots/` 挨着最好找。没有放进 `packaging/`，那里是发布用的脚本。
- **各语言的邮件文字单独放一个 JSON 文件。** 原来文字和代码混在一个 Python 文件里，后加的四种语言是用另一种格式追加进去的。分开后加一种语言只改 `samples.json`。
- **工具从 `PATH` 找，由一个专门的 Nix shell 提供。** sway、grim、dbus、gnome-keyring 只有截图用得到，放进默认 shell 会让每个人都下载它们，所以另开 `screenshots` shell，在默认 shell 之上加这四个。
- **截图前先编译。** 用旧的 `catmail-gui` 截新加的语言，界面会悄悄显示成英文，以前踩过。现在脚本自己先 `cargo build`。
- **不截进 CI。** 截图依赖本机装的字体，而且只在界面改动后才需要重截，手动跑就够了。

## 方案

- `crates/catmail-testkit/examples/sample-servers.rs`：读一个 JSON 文件，起一个 Gmail 账户和一个标准 IMAP 账户的假服务器，打印端口。`catmail-testkit` 多了开发依赖 `serde_json`。
- `website/screenshots/spec.py`、`samples.json`：把一种语言的文字排成邮件。
- `website/screenshots/capture.py`：编译、起假服务器和临时的 D-Bus 会话与钥匙串、加账户、同步、在无头 sway 里开窗口并截图。默认截全部语言，写到 `website/src/assets/screenshots/`。
- `flake.nix`：`screenshots` shell。
- `docs/architecture/packaging.md`：“首页截图”一节。

验证：

- 新旧两版脚本对八种语言生成的邮件逐封比较，除日期和随机的 MIME 分隔符外完全相同。
- 实际跑了一遍八种语言，输出到临时目录：十六张图都是 2360×1480，列表、会话、标签、附件和正文都正常，没有同步的转圈图标，跑完没有留下进程和临时目录。网站上现有的图没有动。
