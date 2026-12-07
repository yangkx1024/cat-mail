---
title: 常见问题
description: 关于 catmail 的常见问题。
sidebar:
  order: 10
---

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
