---
title: 在 Linux 上安裝
description: 用 Flatpak 在 Linux 上安裝 catmail，或單獨使用命令列工具。
sidebar:
  label: Linux
---

支援 x86_64 與 ARM64（aarch64）。

## 桌面應用

透過 Flatpak 安裝：

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

所需的 GNOME 執行環境會自動從 Flathub 安裝。裝好後從應用程式清單開啟 **catmail**，或執行 `flatpak run net.yangkx.catmail`。

也可以從 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下載 `catmail-<版本>-<架構>.flatpak`，以 `flatpak install --user` 安裝，後續更新方式相同。

### 更新

會隨 `flatpak update` 與軟體中心自動更新。有新版本時，應用程式內也會提示：先點 **安裝更新**，再點 **重新啟動以更新**。

### 使用 Flatpak 內的命令列

Flatpak 已經內含 `catmail` 指令：

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## 單獨安裝命令列

下載 `catmail-<版本>-<架構>-linux.tar.gz`，將 `catmail` 放進 `PATH` 即可。需要 glibc 2.35 以上（Ubuntu 22.04 及之後，或同樣新的其他發行版）。

## 密碼存放

密碼與登入憑證儲存在系統的鑰匙圈中（透過 Linux 標準的 Secret Service 憑證服務，例如 GNOME 鑰匙圈或 KeePassXC）。大多數 Linux 桌面環境都已內建。

## 解除安裝

只解除安裝應用程式，保留郵件與設定（位於 `~/.var/app/net.yangkx.catmail/`）：

```sh
flatpak uninstall --user net.yangkx.catmail
```

若要連同郵件與設定一起刪除：

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
