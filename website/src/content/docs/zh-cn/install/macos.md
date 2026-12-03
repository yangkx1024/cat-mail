---
title: 在 macOS 上安装
description: 在 Apple 芯片的 Mac 上安装 catmail。
sidebar:
  label: macOS
---

catmail 需要 Apple 芯片的 Mac，macOS 12 及以上。登录时自动打开需要 macOS 13 及以上。

## 应用

1. 从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载 `catmail-<版本>-aarch64.dmg`，它经过 Apple 的签名和公证。
2. 打开它，把 **catmail** 拖进“应用程序”。

### 更新

第二次打开 catmail 时，它会问你要不要自动检查更新。有新版本时，它会显示新版本的内容，你同意后再安装，通常只下载有变化的部分。也可以从应用菜单里手动检查。

## 命令行

下载 `catmail-<版本>-aarch64-macos.tar.gz`，把 `catmail` 放到 `PATH` 里。

## 密码

密码和登录凭据保存在你的登录钥匙串里。

## 卸载

退出 catmail，把它从“应用程序”拖到废纸篓。邮件和设置在 `~/Library/Application Support/net.yangkx.catmail`，删掉这个文件夹就能清除它们；密码要在“钥匙串访问”里删掉名为 `catmail` 的条目。
