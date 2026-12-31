---
title: 常见问题
description: 关于 catmail 的常见问题。
sidebar:
  order: 10
---

## catmail 是基于 Electron 开发的吗？

不是。catmail 使用 Rust 和各系统原生界面工具包构建（Linux 上为 GTK 4，macOS 上为 AppKit，Windows 上为 Win32），仅在阅读邮件正文时调用系统自带的 WebView（`WebKitGTK`、`WKWebView` 或 `WebView2`），不打包 Chromium。

## catmail 支持哪些邮箱服务商？

catmail 支持任意标准 IMAP 和 SMTP 邮箱。Google（Gmail、Google Workspace）和 Microsoft（Outlook.com、Microsoft 365）支持浏览器 OAuth 2.0 登录，Gmail 标签会原样保留；iCloud 邮箱、QQ 邮箱、网易邮箱等可通过应用专用密码或授权码连接，详见[快速上手](/zh-cn/guides/getting-started/)。

## catmail 可以接入 Claude Code、Codex 或 Cursor 等 AI 智能体吗？

可以。catmail 内置仅监听本机 `127.0.0.1` 的模型上下文协议（MCP）服务器，默认关闭，让你无需更换服务商、也不必将凭据交给云端服务，就能把传统的 IMAP / SMTP、Gmail 或 Outlook 邮箱安全接入 AI 智能体。你可以为每个智能体签发独立令牌，限定其可访问的账户以及从只读到发信的五档权限，且默认发信前需经你确认，详见 [AI 智能体（MCP）](/zh-cn/guides/ai-agents/)。

## catmail 支持离线使用和中文全文搜索吗？

支持。同步下来的邮件都保存在本地 SQLite 数据库中，断网也能阅读、整理和全文搜索（支持英文、中文、日文、韩文正文）。离线时的操作会进入本地队列，连网后自动同步到服务器。

## catmail 支持多邮箱聚合文件夹、会话视图和三栏布局吗？

支持。你可以按需添加多个邮箱账户，侧栏顶部的 **聚合文件夹** 会合并各账户的文件夹与 Gmail 标签，方便集中处理。同一往来中的邮件默认按会话归并（可在 **设置 › 阅读** 中关闭），读信区会展示同会话的较早与较新邮件并自动折叠末尾引用。读信区默认随选信展开与收起，也可以在 **设置 › 阅读** 中开启 **始终显示读信区** 保持三栏常驻；窗口会记住大小、位置与各栏宽度。

## catmail 带日历、通讯录管理或 PGP 加密吗？

不带。catmail 专注于轻快、本地优先的邮件收发体验，同时提供[命令行工具](/zh-cn/guides/command-line/)和本机 [MCP 接入](/zh-cn/guides/ai-agents/)，不包含日历、RSS 阅读器或 PGP/S/MIME 加密功能。

## 我的邮件会经过 catmail 的服务器吗？

不会。catmail 没有服务器：它直接连接你的邮箱服务商，邮件、设置和日志都存在[你的设备上](/zh-cn/guides/data-locations/)。它会连接哪些地方，都列在[隐私政策](/zh-cn/privacy/)里。

## 用 Google 登录不了

Google 审核 catmail 期间，只有测试用户能用 Google 登录。在那之前，可以用应用专用密码添加 Gmail，见[快速上手](/zh-cn/guides/getting-started/#gmail)。

## Gmail 的标签显示成了文件夹

Gmail 允许 IMAP 访问“所有邮件”时，catmail 会把 Gmail 的标签显示在 **标签** 下。不允许时，侧栏会给出提示，标签显示成文件夹。在 Gmail 的设置里打开 **标签** 页，为“所有邮件”勾选 **在 IMAP 中显示**。

## 邮件里的图片不显示

打开邮件时，catmail 不会从网上加载任何内容：远程图片可以让发件人知道你何时、在哪里读了信。要看图片，在邮件里选 **显示远程图片**。

## 关了窗口，catmail 还在运行

这是 **关闭窗口后保持后台运行**，默认开启：catmail 留在系统托盘或菜单栏里，继续同步邮件、提醒新邮件。要退出，用托盘菜单或按 `Ctrl+Q`（Mac 上是 `Cmd+Q`），也可以在 **设置 › 通用** 里关掉这一项。

## 命令行提示另一个 catmail 正在使用这个文件夹

同一时间只能有一个 catmail 打开你的邮件目录，说明应用已经在运行了（可能在后台）。先退出应用，或者让脚本通过 [MCP](/zh-cn/guides/ai-agents/) 调用正在运行的应用。`catmail mcp token` 任何时候都能用。

## 发件箱里的邮件显示“未确认是否送达”

邮件已经交给邮箱服务器，但服务器确认之前连接断开了，所以它可能已经送达。catmail 绝不会自己重发，以免对方收到两封。先向收件人确认，再选 **标记为已发送**；没收到就选 **重新发送**。

## Linux 上 catmail 保存不了密码

catmail 通过 Linux 的 Secret Service 密钥环协议把密码存在桌面环境的密钥环里。大多数桌面环境都自带；精简的系统上可以安装 GNOME Keyring，或者 KeePassXC（并开启它的 Secret Service 集成）。

## Windows 提示安装包有风险

安装包还没有代码签名，SmartScreen 可能会提示风险：点 **更多信息**，再点 **仍要运行**。见[在 Windows 上安装](/zh-cn/install/windows/)。

## 遇到问题去哪里反馈？

在 [GitHub](https://github.com/yangkx1024/cat-mail/issues) 上提 issue。附上[数据目录](/zh-cn/guides/data-locations/)里的日志 `logs/catmail.log` 会很有帮助。日志里没有邮件内容，但可能包含你的邮箱地址，附上之前请先看一遍。
