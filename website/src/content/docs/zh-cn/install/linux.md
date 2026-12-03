---
title: 在 Linux 上安装
description: 用 Flatpak 在 Linux 上安装 catmail，或者只装命令行。
sidebar:
  label: Linux
---

catmail 支持 x86_64 和 aarch64。

## 应用

从 catmail 自己的 Flatpak 仓库安装：

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

需要的 GNOME runtime，Flatpak 会一并从 Flathub 装上。装好后从应用列表里打开 **catmail**，或者运行 `flatpak run net.yangkx.catmail`。

也可以从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载 `catmail-<版本>-<架构>.flatpak`，用 `flatpak install --user` 安装。两种方式的更新方式相同。

### 更新

应用随 `flatpak update` 和软件中心更新。有新版本时，catmail 也会提示你，点一下就能更新并重启。

### Flatpak 里的命令行

Flatpak 里带着 `catmail` 命令：

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## 只装命令行

下载 `catmail-<版本>-<架构>-linux.tar.gz`，把 `catmail` 放到 `PATH` 里。需要 glibc 2.35 及以上（即 Ubuntu 22.04 及之后的发行版）。

## 密码

密码和登录凭据由 Secret Service 的提供者保存，比如 GNOME 密钥环或 KeePassXC。大多数桌面环境都自带一个。

## 卸载

```sh
flatpak uninstall --user net.yangkx.catmail
```

邮件和设置会留在 `~/.var/app/net.yangkx.catmail/` 里；加上 `--delete-data` 会把它们一起删掉。
