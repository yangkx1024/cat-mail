---
title: 下载
description: 下载 Linux、macOS 和 Windows 版的 catmail。
---

所有版本都在 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 上，附有 `SHA256SUMS` 文件，可以用它核对下载的文件。装好之后，应用会自己更新。

## Linux

x86_64 和 aarch64，以 Flatpak 安装：

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

命令行已经包含在里面，也可以单独下载：`catmail-<版本>-<架构>-linux.tar.gz`。见[在 Linux 上安装](/zh-cn/install/linux/)。

## macOS

Apple 芯片，macOS 12 及以上：`catmail-<版本>-aarch64.dmg`，已签名并公证。命令行是 `catmail-<版本>-aarch64-macos.tar.gz`。见[在 macOS 上安装](/zh-cn/install/macos/)。

## Windows

x64 和 ARM64，Windows 10 及以上：`catmail-<版本>-x86_64-setup.exe` 或 `catmail-<版本>-aarch64-setup.exe`。命令行是 `catmail-<版本>-<架构>-windows.zip`。见[在 Windows 上安装](/zh-cn/install/windows/)。

## 源码

catmail 是开源软件，按 Apache 2.0 或 MIT 许可任选其一授权。自己构建见 [README](https://github.com/yangkx1024/cat-mail#构建)。
