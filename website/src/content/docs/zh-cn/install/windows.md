---
title: 在 Windows 上安装
description: 在 x64 或 ARM64 的 Windows 10、11 上安装 catmail。
sidebar:
  label: Windows
---

catmail 支持 Windows 10 及以上，x64 和 ARM64 都有。

## 应用

1. 从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载适合你电脑的安装程序：x64 用 `catmail-<版本>-x86_64-setup.exe`，ARM64 用 `catmail-<版本>-aarch64-setup.exe`。
2. 运行它。catmail 只装在当前用户下，不需要管理员权限。Windows 10 上如果缺 WebView2 运行时，安装程序会先装上它。

安装程序还没有代码签名，SmartScreen 可能会拦下它：点“更多信息”，再点“仍要运行”。

### 更新

有新版本时，catmail 会提示你。它会下载更新（通常只有变化的部分），重启时装上。

## 命令行

下载 `catmail-<版本>-<架构>-windows.zip`，把 `catmail.exe` 放到 `PATH` 里。

## 密码

密码和登录凭据保存在 Windows 凭据管理器里。

## 卸载

在“设置 › 应用 › 已安装的应用”里卸载 catmail。邮件、设置和密码都会保留；邮件和设置在 `%APPDATA%\yangkx\catmail`。
