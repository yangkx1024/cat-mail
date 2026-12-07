---
title: テーマ
description: catmail の配色を選んだり、ターミナルのカラースキームを取り込んだりできます。
sidebar:
  order: 4
---

**設定 › 外観** で **システム**、**ライト**、**ダーク** から選びます。**システム** はコンピューターのライト／ダークモードに合わせます。さらに **ライトテーマ** と **ダークテーマ** を 1 つずつ選ぶと、catmail は外観に合うほうを使います。

catmail 独自のライトとダークのテーマに加えて、Catppuccin Latte と Mocha、Gruvbox Light と Dark、Solarized Light と Dark、Nord、Tokyo Night、Dracula が入っています。

## テーマをインポート

catmail はターミナルのカラースキームをそのまま使えます。どのテーマも背景色、前景色、16 色のターミナルカラーから作られるので、ターミナルで気に入っている配色がメールにもなじみます。

1. **設定 › 外観** で **テーマをインポート** をクリックし、ファイルを選びます。
2. catmail がテーマを表示します（ファイルに複数のテーマがあればすべて表示します）。**インポート** をクリックします。

テーマを 1 つだけインポートすると、catmail は合うほうのモード（ライトまたはダーク）にすぐ適用します。インポートしたテーマには一覧で **インポート済み** と表示されます。

catmail が読めるのは Alacritty（`.toml`）、kitty（`.conf`）、Ghostty、WezTerm（`.toml`）、Windows Terminal（`.json`）、iTerm2（`.itermcolors`）、foot（`.ini`）、Xresources、base16 と base24（`.yaml`）のカラースキームと、GPUI Kit のテーマ（`.json`）です。形式はファイル名ではなく中身から判別します。

## テーマフォルダ

インポートしたテーマは、catmail の[設定フォルダ](/ja/guides/data-locations/)にある `themes` フォルダにファイルとして保存されます。**テーマフォルダを開く** をクリックして開けます。テーマはそこで手動で編集したり削除したりでき、catmail は起動時にこのフォルダを読み込みます。
