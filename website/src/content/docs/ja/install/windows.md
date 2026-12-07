---
title: Windows へのインストール
description: Windows 10・11（x64 / ARM64）に catmail をインストールする手順。
sidebar:
  label: Windows
---

Windows 10 と 11 の x64・ARM64 に対応しています。

## デスクトップアプリ

1. [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) からインストーラーをダウンロードします：通常の PC は `catmail-<バージョン>-x86_64-setup.exe`、ARM64 PC は `catmail-<バージョン>-aarch64-setup.exe` を選んでください。
2. インストーラーを実行します。現在のユーザー向けにインストールされるため管理者権限は不要です。Windows 10 に WebView2（メール本文の表示に使われる Microsoft の Web コンポーネント）が入っていない場合は自動で導入されます。

現在インストーラーにはコード署名（Windows 開発者証明書による署名）がないため、Windows SmartScreen の警告が出ることがあります。その場合は「詳細情報」→「実行」を選んでください。

### アップデート

新しいバージョンが公開されるとアプリが通知します。**アップデートをインストール** でダウンロードし、**再起動してアップデート** で適用します。

## コマンドライン

`catmail-<バージョン>-<アーキテクチャ>-windows.zip` をダウンロードし、`catmail.exe` を `PATH` の通った場所へ置いてください。

## パスワードの保存

パスワードとサインイントークンは Windows 資格情報マネージャーに保存されます。

## アンインストール

「設定 › アプリ › インストールされているアプリ」から catmail をアンインストールできます。メール、設定、パスワードは残ります（ローカルファイルは `%APPDATA%\yangkx\catmail` にあります）。
