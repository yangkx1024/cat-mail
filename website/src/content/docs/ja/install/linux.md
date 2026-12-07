---
title: Linux へのインストール
description: Flatpak で Linux に catmail をインストールするか、コマンドライン単体で利用する手順。
sidebar:
  label: Linux
---

x86_64 と ARM64（aarch64）に対応しています。

## デスクトップアプリ

Flatpak でインストールします：

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

必要な GNOME ランタイムは Flathub から自動で導入されます。インストール後、アプリ一覧から **catmail** を起動するか、`flatpak run net.yangkx.catmail` を実行してください。

[GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) から `catmail-<バージョン>-<アーキテクチャ>.flatpak` をダウンロードし、`flatpak install --user` で入れることもできます。更新の仕組みは同じです。

### アップデート

`flatpak update` やソフトウェアセンターから自動で更新されます。新しいバージョンが出たときはアプリ内にも通知が届き、**アップデートをインストール**、**再起動してアップデート** の順に押すと更新できます。

### Flatpak 内のコマンドライン

Flatpak パッケージには `catmail` コマンドも含まれています：

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## コマンドライン単体

`catmail-<バージョン>-<アーキテクチャ>-linux.tar.gz` をダウンロードし、`catmail` を `PATH` の通った場所へ置いてください。glibc 2.35 以降が必要です（Ubuntu 22.04 以降、または同程度に新しい他のディストリビューション）。

## パスワードの保存

パスワードとサインイントークンは、Linux 標準の認証情報ストレージである Secret Service（GNOME Keyring や KeePassXC などのキーリング）に保存されます。ほとんどの Linux デスクトップ環境に標準で備わっています。

## アンインストール

メールと設定（`~/.var/app/net.yangkx.catmail/`）を残してアプリだけを削除する場合：

```sh
flatpak uninstall --user net.yangkx.catmail
```

メールと設定もまとめて削除する場合：

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
