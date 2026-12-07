---
title: 在 Linux 上安装
description: 用 Flatpak 在 Linux 上安装 catmail，或单独使用命令行。
sidebar:
  label: Linux
---

支持 x86_64 和 ARM64（aarch64）。

## 桌面应用

用 Flatpak 安装：

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

所需的 GNOME 运行时会自动从 Flathub 安装。装好后在应用列表里打开 **catmail**，或运行 `flatpak run net.yangkx.catmail`。

也可以从 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下载 `catmail-<版本>-<架构>.flatpak`，用 `flatpak install --user` 安装，后续更新方式相同。

### 更新

会随 `flatpak update` 和软件中心自动更新。有新版本时，应用内也会提示：先点 **安装更新**，再点 **重启以更新**。

### 使用 Flatpak 里的命令行

Flatpak 已经自带 `catmail` 命令：

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## 单独安装命令行

下载 `catmail-<版本>-<架构>-linux.tar.gz`，把 `catmail` 放到 `PATH` 中即可。需要 glibc 2.35 及以上（Ubuntu 22.04 及之后，或同样新的其他发行版）。

## 密码存放

密码和登录凭据保存在系统的密钥环中（通过 Linux 标准的 Secret Service 凭据服务，如 GNOME 密钥环或 KeePassXC）。大多数 Linux 桌面环境都已自带。

## 卸载

仅卸载应用，保留邮件和设置（位于 `~/.var/app/net.yangkx.catmail/`）：

```sh
flatpak uninstall --user net.yangkx.catmail
```

如果要连同邮件和设置一起删除：

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
