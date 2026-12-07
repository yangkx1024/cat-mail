---
title: 在 macOS 上安装
description: 在 Apple 芯片的 Mac 上安装 catmail。
sidebar:
  label: macOS
---

需要 Apple 芯片的 Mac 和 macOS 12 及以上系统（开机自启需要 macOS 13 及以上）。

## 桌面应用

1. 从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载 `catmail-<版本>-aarch64.dmg`（磁盘映像已通过 Apple 签名和公证）。
2. 打开安装包，把 **catmail** 拖进“应用程序”。

### 更新

第二次打开时，catmail 会询问是否开启自动检查更新。发现新版本后会先展示更新说明，经你确认再安装。你也可以随时在应用菜单里手动检查。

## 命令行

下载 `catmail-<版本>-aarch64-macos.tar.gz`，把 `catmail` 放到 `PATH` 中即可。

## 密码存放

密码和登录凭据保存在 macOS 登录钥匙串里。

## 卸载

退出 catmail，从“应用程序”拖进废纸篓即可。如果想一并清除本地邮件和设置，删掉 `~/Library/Application Support/net.yangkx.catmail`，并在“钥匙串访问”中删掉名为 `catmail` 的条目。
