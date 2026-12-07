---
title: データの保存場所
description: catmail がメール、設定、ログを保存するフォルダの場所。
sidebar:
  order: 9
---

catmail のデータはすべてお使いの端末にあり、2 つのフォルダに分かれています：

- **データフォルダ**：メール、添付ファイル、ログ（`logs/catmail.log`）。
- **設定フォルダ**：アプリの設定と MCP トークン。

| OS | データフォルダ | 設定フォルダ |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux（Flatpak） | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

コマンドラインでは `--data-dir` / `--config-dir` オプション、または環境変数 `CATMAIL_DATA_DIR` / `CATMAIL_CONFIG_DIR` で別の場所を指定できます。

パスワードとサインイントークンはこれらのフォルダには置かれず、OS のキーリング／キーチェーン／資格情報マネージャーに保存されます。

catmail を別のコンピューターに移したり、アカウント・ルール・下書きの控えを取ったりする場合は、これらのフォルダを直接コピーせず、[バックアップと復元](/ja/guides/backup/)を使ってください。

同じデータフォルダを同時に開ける catmail は 1 つだけです。アプリが起動中（バックグラウンド常駐を含む）は、コマンドラインから同じデータフォルダは開けません（`catmail mcp token` を除く）。
