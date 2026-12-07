---
title: 在 Windows 上安装
description: 在 Windows 10 或 11（x64 / ARM64）上安装 catmail。
sidebar:
  label: Windows
---

支持 Windows 10 和 11，提供 x64 和 ARM64 版本。

## 桌面应用

1. 从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载安装程序：常见电脑选 `catmail-<版本>-x86_64-setup.exe`，ARM64 电脑选 `catmail-<版本>-aarch64-setup.exe`。
2. 双击运行。安装程序只安装到当前用户，不需要管理员权限。如果 Windows 10 缺少 WebView2（用于渲染邮件正文的 Microsoft 网页组件），安装程序会自动补装。

由于安装程序目前尚未进行代码签名（使用 Windows 开发者证书签名），Windows SmartScreen 可能会弹出警告：点“更多信息”，再点“仍要运行”。

### 更新

有新版本时，catmail 会提示你。点 **安装更新** 下载新版本，再点 **重启以更新** 完成升级。

## 命令行

下载 `catmail-<版本>-<架构>-windows.zip`，把 `catmail.exe` 放到 `PATH` 中即可。

## 密码存放

密码和登录凭据保存在 Windows 凭据管理器里。

## 卸载

在“设置 › 应用 › 已安装的应用”里卸载 catmail。卸载不会删除你的邮件、设置和密码；本地文件位于 `%APPDATA%\yangkx\catmail`。
