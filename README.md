# catmail

[![CI](https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yangkx1024/cat-mail/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/yangkx1024/cat-mail)](https://github.com/yangkx1024/cat-mail/releases/latest)

用 Rust 编写的跨平台邮件客户端，同时提供图形界面（`catmail-gui`）和命令行（`catmail`）。

> 早期开发中：图形界面已发布 macOS 磁盘映像与 Linux Flatpak，Windows 目前只发布命令行（图形界面可从源码构建）；接口与数据库结构仍可能变化。

## 特点

### 轻量

- **原生界面**：基于 [Native Shell](https://github.com/longbridge/nsh)（Linux 用 GTK 4，macOS 用 AppKit），正文交给系统 WebView（WebKitGTK / WKWebView）；没有 Electron，不自带浏览器内核。
- **本地优先**：全部数据存在单个本地 SQLite 中，离线可读、可搜索、可操作；正文在后台按每日限额预取（没打开过的邮件也能搜到正文，更早的搜索时自动问服务器），大附件打开时才下载。
- **低开销常驻**：关闭窗口后可在后台继续同步，同时释放窗口与 WebView 渲染进程占用的内存。

### 安全

- **凭据隔离**：密码和 OAuth 的 refresh token 只存系统密钥环，不进 SQLite；access token 只在内存里。
- **不可信内容隔离**：邮件 HTML 先清洗再显示；正文页面禁用脚本且断网（CSP 拦截一切外链请求），远程图片默认不加载，点击后才由引擎代为下载（不带 cookie 和 Referer）。
- **只读不改状态**：同步和阅读只用 `EXAMINE` 与 `BODY.PEEK`，不修改服务器状态；“打开即已读”可在设置中关闭。
- **发信绝不偷偷重发**：发出后未收到服务器确认的邮件（`unknown`）不会自动重发，交由用户决定。
- **最小信任面**：TLS 仅用 `rustls`（禁止 OpenSSL 等第二套加密栈）；除桌面前端调用 AppKit、`malloc_trim` 等少量系统接口外，所有 crate 禁用 `unsafe`；依赖每周自动做 `cargo deny` 审计。

### 简洁高效

- **专注阅读与写作**：三栏布局、多账户合并收件箱（All Inboxes）、独立富文本写信窗口（支持格式与内嵌图片），常用操作均有快捷键。
- **实时提醒**：IMAP IDLE 推送新邮件，托盘（macOS 为菜单栏与 Dock）显示未读数，支持系统通知与开机自启。
- **离线队列**：标记、移动、删除先改本地再经队列同步到服务器，离线照常可用。
- **检索与组织**：中日韩文字全文搜索、视图按标记过滤；完整支持 Gmail 标签与单账户多发件身份。
- **终端主题导入**：可直接导入 Alacritty、kitty、Ghostty、WezTerm、iTerm2 等终端配色。
- **命令行与 AI Agent**：命令行覆盖全部功能，`--json` 输出便于脚本调用；内置 MCP 服务（`catmail serve` 或在图形界面托管），可按权限层级和账户范围让 AI agent 读信、整理、写草稿或经确认后发信。

> **登录范围**：IMAP / SMTP 都支持密码登录（Gmail 等服务商也可用应用专用密码），Microsoft（Outlook.com、Microsoft 365）和 Google（Gmail、Google Workspace）账户还可以在浏览器里用 OAuth 2.0 登录（SASL XOAUTH2），见[设计](docs/architecture/oauth.md)。
> Google 的登录要先通过 Google 的受限权限审核才对所有人开放，在此之前只有列出的测试用户能用；Microsoft 365 的部分租户在 catmail 完成发布者验证之前需要管理员同意。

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
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo deny check
```

不用 Nix 时，安装 `rust-toolchain.toml` 指定的 `stable` 工具链，以及 GTK 4 与 WebKitGTK 6.0（2.42 及以上）开发包（包名见 [`.github/workflows/ci.yml`](.github/workflows/ci.yml)）。

- **macOS**：flake 不提供 macOS dev shell；安装 `rust-toolchain.toml` 指定的工具链和 `cargo-deny` 后，直接运行上面的 `cargo` 命令即可（打包 `.dmg` 另需 Xcode）。

对真实的 Dovecot 和 mailpit 运行协议测试（Linux，不能以 root 运行）：

```sh
nix develop .#testenv -c testenv/dovecot/run.sh   # 在另一个终端执行它打印的 export，然后：
cargo test -p catmail-core --test dovecot --test submission
```

参与开发（包括 AI agent）请先阅读 [AGENTS.md](AGENTS.md)。

## 架构

核心是一个与 UI 无关的邮件引擎，对外只暴露 `MailClient` 门面；命令行与图形界面是其上平级的两个前端。

| crate | 职责 |
|---|---|
| `catmail-types` | 领域类型，纯数据 |
| `catmail-store` | SQLite、迁移、repository、FTS5、内容寻址 `BlobStore` |
| `catmail-proto` | IMAP / SMTP / MIME、远程图片 HTTP 下载 |
| `catmail-html` | 邮件 HTML 清洗、读信区图片/深色改写与转纯文本，纯函数 |
| `catmail-core` | 引擎与 `MailClient` 门面，前端唯一依赖 |
| `catmail-mcp` | 经 MCP 提供给 AI agent 的工具、令牌与本机 HTTP 服务 |
| `catmail-frontend` | 桌面端与 UI 库无关的逻辑：设置、主题、侧栏/列表/写信/发件箱模型、命令、托盘、开机启动、MCP 托管 |
| `catmail-cli` | `catmail` 命令行 |
| `catmail-gui` | `catmail-gui` 图形界面（Native Shell：GTK 4 / AppKit，正文在 WebView 中） |
| `catmail-testkit` | 可注入故障的假 IMAP / SMTP 服务器（仅测试依赖） |

依赖方向：`types ← store, proto ← core ← cli / gui`，`html ← proto, core`，`core ← frontend ← gui`，`core ← mcp ← cli, frontend`。设计细节见 [docs/architecture.md](docs/architecture.md) 及 [docs/architecture/](docs/architecture/)。

## 路线图

| 阶段 | 内容 | 状态 |
|---|---|---|
| M0 | 存储、密钥环、数据目录锁、`MailClient` 门面 | ✅ |
| M1 | IMAP 只读同步、协议测试环境 | ✅ |
| M2 | 正文与附件按需下载、全文搜索、blob GC | ✅ |
| M3 | 草稿、SMTP 发信与 outbox、保存到已发送 | ✅ |
| M4 | 离线操作队列、IDLE 推送与后台同步、草稿同步到服务器 | ✅ |
| M5 | 图形界面（起初基于 GPUI，后迁至 Native Shell） | ✅ |
| M6 | 打包：macOS `.dmg` 与 CLI ✅；Linux Flatpak（自己的仓库，自动更新）与 CLI ✅；Windows 图形界面（接入 Native Shell Windows 后端 ✅；托盘、通知、开机启动 ✅）、安装包（Velopack，自动更新）与 CLI ✅，待真机验证 | 进行中 |
| M7 | MCP（[设计](docs/architecture/mcp.md)）：只读、整理、草稿与附件、令牌层级/账户范围/限额、经确认发信、`catmail serve` 与 GUI 托管 ✅；无界面服务器密码（systemd credentials）与 systemd / launchd 服务示例 | 进行中 |
| M8 | OAuth 登录（[设计](docs/architecture/oauth.md)）：Microsoft 与 Google 账户的 XOAUTH2、发件地址候选、重新登录，命令行与图形界面 ✅；Microsoft 365 账户、Windows 密钥环与 Flatpak 实测，Microsoft 发布者验证与 Google 受限权限审核 | 进行中 |

之后：前端通过 IPC 连接正在运行的引擎（让图形界面与命令行可同时访问同一数据目录）。

## 许可

双许可，任选其一：[Apache License 2.0](LICENSE-APACHE) 或 [MIT License](LICENSE-MIT)。

除非你明确声明，否则你有意提交给本项目的任何贡献，按 Apache-2.0 许可的定义，都将按上述双许可授权，不附加任何其他条款或条件。
