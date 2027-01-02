<div align="center">
  <a href="https://catmail.yangkx.net/zh-cn/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="crates/catmail-frontend/assets/app-icon/catmail-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset="crates/catmail-frontend/assets/app-icon/catmail-light.svg" />
      <img src="crates/catmail-frontend/assets/app-icon/catmail-light.svg" alt="catmail" width="96" height="96" />
    </picture>
  </a>

  <h1>catmail</h1>

  <p>用 Rust 编写的轻量、本地优先跨平台邮件客户端，支持 Linux、macOS 和 Windows，同时提供图形界面（<code>catmail-gui</code>）与命令行（<code>catmail</code>）。</p>

  <p>
    <a href="https://catmail.yangkx.net/zh-cn/">官方网站</a> ·
    <a href="https://catmail.yangkx.net/zh-cn/download/">下载</a> ·
    <a href="https://catmail.yangkx.net/zh-cn/guides/getting-started/">使用指南</a> ·
    <a href="README.md">English</a>
  </p>

  <p>
    <a href="https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml"><img src="https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
    <a href="https://github.com/yangkx1024/cat-mail/releases/latest"><img src="https://badgen.net/github/release/yangkx1024/cat-mail" alt="Release" /></a>
  </p>
</div>

## 特点

### 轻量

- **原生界面**：基于 [Native Shell](https://github.com/longbridge/nsh)（Linux 用 GTK 4，macOS 用 AppKit，Windows 用 Win32），正文交给系统 WebView（WebKitGTK / WKWebView / WebView2）；没有 Electron，不自带浏览器内核。
- **本地优先**：全部数据存在单个本地 SQLite 数据库中，离线也能阅读、搜索和操作；正文在后台按每日限额预取（没打开过的邮件也能搜到正文，更早的邮件在搜索时自动向服务器查询），大附件打开时才下载。
- **低开销常驻**：关闭窗口后可在后台继续同步，同时释放窗口与 WebView 渲染进程占用的内存。

### 安全

- **凭据隔离**：密码和 OAuth 的 refresh token 只存系统密钥环，不进 SQLite；access token 只在内存里。只有你选择用口令加密的备份才会带上密码。
- **不可信内容隔离**：邮件 HTML 与样式表先清洗再显示；正文页面禁用脚本且断网（CSP 拦截一切外链请求），远程图片默认不加载，点击后才由引擎代为下载（不带 cookie 和 Referer）。
- **只读不改状态**：同步和阅读只用 `EXAMINE` 与 `BODY.PEEK`，不修改服务器状态；“打开即已读”可在设置中关闭。
- **绝不静默重发**：如果发出后未收到服务器确认（不确定是否已送达），邮件会保持待确认状态，绝不自动重发，交由你决定重试或标为已发送。
- **最小信任面**：TLS 仅用 `rustls`（禁止 OpenSSL 等第二套加密栈）；除桌面前端调用少量系统接口（AppKit、Win32、Linux 内存释放等）外，其余 crate 禁用 `unsafe`；依赖每周自动做 `cargo deny` 审计。

### 简洁高效

- **专注阅读与写作**：三栏布局、跨账户的统一文件夹、独立富文本写信窗口（支持格式与内嵌图片）、常用操作均有快捷键，支持 Linux、macOS 和 Windows 应用内更新。
- **实时提醒**：IMAP IDLE 推送新邮件，托盘（macOS 为菜单栏与 Dock）显示未读数，支持系统通知与开机自启。
- **离线队列**：标记、移动、删除先改本地再经队列同步到服务器，离线照常可用。
- **检索与组织**：中日韩文字全文搜索、视图按标记过滤；完整支持 Gmail 标签与单账户多发件身份。
- **终端主题导入**：可直接导入 Alacritty、kitty、Ghostty、WezTerm、Windows Terminal、iTerm2 等终端配色。
- **命令行与 AI Agent**：命令行覆盖全部功能，`--json` 输出便于脚本调用；内置本机 MCP 服务（`catmail serve` 或在图形界面托管），可按权限层级和账户范围让 AI agent 读信、整理、写草稿或经确认后发信。

> **登录范围**：IMAP / SMTP 都支持密码登录（Gmail、iCloud、QQ 邮箱、网易邮箱等也可用应用专用密码或授权码），Microsoft（Outlook.com、Microsoft 365）和 Google（Gmail、Google Workspace）账户还可以在浏览器里用 OAuth 2.0 登录（SASL XOAUTH2），见[设计](docs/architecture/oauth.md)。
> Google 的登录要先通过 Google 的受限权限审核才对所有人开放，在此之前只有列出的测试用户能用（可以先用应用专用密码连接 Gmail）；Microsoft 365 的部分租户在 catmail 完成发布者验证之前需要管理员同意。

## 使用

下载、安装和使用说明都在项目网站上（[English](https://catmail.yangkx.net/) · [简体中文](https://catmail.yangkx.net/zh-cn/) · [繁體中文](https://catmail.yangkx.net/zh-tw/) · [日本語](https://catmail.yangkx.net/ja/)）：

- [下载](https://catmail.yangkx.net/zh-cn/download/)，以及 [Linux](https://catmail.yangkx.net/zh-cn/install/linux/)、[macOS](https://catmail.yangkx.net/zh-cn/install/macos/)、[Windows](https://catmail.yangkx.net/zh-cn/install/windows/) 的安装说明
- [快速上手](https://catmail.yangkx.net/zh-cn/guides/getting-started/)：添加账户，常见邮箱的应用专用密码
- [设置](https://catmail.yangkx.net/zh-cn/guides/settings/)、[主题](https://catmail.yangkx.net/zh-cn/guides/themes/)、[快捷键](https://catmail.yangkx.net/zh-cn/guides/keyboard-shortcuts/)
- [命令行](https://catmail.yangkx.net/zh-cn/guides/command-line/)：`--json` 的结构与退出码的细节见 [docs/architecture/cli.md](docs/architecture/cli.md)
- [AI 智能体（MCP）](https://catmail.yangkx.net/zh-cn/guides/ai-agents/)
- [数据存放位置](https://catmail.yangkx.net/zh-cn/guides/data-locations/)、[常见问题](https://catmail.yangkx.net/zh-cn/guides/faq/)

## 构建

- **Linux（推荐 Nix flake）**：flake 只可见 git 跟踪的文件，新文件需先 `git add -N`：

```sh
nix develop
cargo build --release           # 产物：target/release/catmail、target/release/catmail-gui
cargo nextest run --workspace   # cargo-nextest；`cargo test --workspace` 跑的是同样的测试，慢几倍
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all
cargo deny check
```

不用 Nix 时，安装 `rust-toolchain.toml` 指定的 `stable` 工具链，以及 GTK 4 与 WebKitGTK 6.0（2.42 及以上）开发包（包名见 [`.github/workflows/ci.yml`](.github/workflows/ci.yml)）。

- **macOS**：flake 不提供 macOS dev shell；安装 `rust-toolchain.toml` 指定的工具链和 `cargo-deny`、`cargo-nextest` 后，直接运行上面的 `cargo` 命令即可（打包 `.dmg` 另需 Xcode）。

- **Windows**：安装 `rust-toolchain.toml` 指定的 MSVC 工具链和 `cargo-deny`、`cargo-nextest` 后，直接运行上面的 `cargo` 命令即可，无需额外的系统库。

对真实的 Dovecot 和 mailpit 运行协议测试（Linux，不能以 root 运行）：

```sh
nix develop .#testenv -c testenv/dovecot/run.sh   # 在另一个终端执行它打印的 export，然后：
cargo nextest run -p catmail-core dovecot::
```

## 参与贡献

欢迎贡献。参与开发（包括 AI agent）请先阅读 [AGENTS.md](AGENTS.md)。

- **修 bug 和小改进**：直接提 pull request。
- **新功能和对现有行为的改动**：请先在 [issues](https://github.com/yangkx1024/cat-mail/issues) 里开一个 feature request，等到回复后再动手写代码。写几行想要什么、为什么就够了。不是每个功能都适合 catmail，先商量好设计，可以避免双方在一个合不进去的 pull request 上白费功夫。
- **一个 pull request 只做一件事**：互不相关的改动分开提，更容易审，也更容易被接受。

## 架构

分层、关键设计与各子系统说明见 [docs/architecture.md](docs/architecture.md) 及 [docs/architecture/](docs/architecture/)。

## 许可

双许可，任选其一：[Apache License 2.0](LICENSE-APACHE) 或 [MIT License](LICENSE-MIT)。

除非你明确声明，否则你有意提交给本项目的任何贡献，按 Apache-2.0 许可的定义，都将按上述双许可授权，不附加任何其他条款或条件。
