---
title: macOS へのインストール
description: Apple シリコン搭載 Mac に catmail をインストールする手順。
sidebar:
  label: macOS
---

Apple シリコン搭載 Mac と macOS 12 以降が必要です（ログイン時の自動起動は macOS 13 以降）。

## デスクトップアプリ

1. [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) から `catmail-<バージョン>-aarch64.dmg` をダウンロードします（このディスクイメージは Apple の署名・公証済みです）。
2. ファイルを開き、**catmail** を「アプリケーション」フォルダへドラッグします。

### アップデート

2 回目の起動時に、アップデートを自動確認するかどうか尋ねられます。新バージョンがある場合はリリースノートを表示し、確認してからインストールします。アプリメニューからいつでも手動確認もできます。

## コマンドライン

`catmail-<バージョン>-aarch64-macos.tar.gz` をダウンロードし、`catmail` を `PATH` の通った場所へ置いてください。

## パスワードの保存

パスワードとサインイントークンは macOS のログインキーチェーンに保存されます。

## アンインストール

catmail を終了し、「アプリケーション」からゴミ箱へ移動します。メールと設定も消したい場合は `~/Library/Application Support/net.yangkx.catmail` を削除し、キーチェーンアクセスで `catmail` の項目を削除してください。
