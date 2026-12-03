---
title: テーマ
description: catmail の配色を選んだり、ターミナルのカラースキームを取り込んだりできます。
sidebar:
  order: 3
---

**設定 › 外観** で **システム**、**ライト**、**ダーク** から選びます。**システム** はコンピューターのライト／ダークモードに合わせます。さらに **ライトテーマ** と **ダークテーマ** を 1 つずつ選ぶと、catmail は外観に合うほうを使います。

catmail 独自のライトとダークのテーマに加えて、Catppuccin Latte と Mocha、Gruvbox Light と Dark、Solarized Light と Dark、Nord、Tokyo Night、Dracula が入っています。

## テーマをインポート

catmail はターミナルのカラースキームをそのまま使えます。どのテーマも背景色、前景色、16 色のターミナルカラーから作られるので、ターミナルで気に入っている配色がメールにもなじみます。

1. **設定 › 外観** で **テーマをインポート** をクリックし、ファイルを選びます。
2. catmail がテーマを表示します（ファイルに複数のテーマがあればすべて表示します）。**インポート** をクリックします。

テーマを 1 つだけインポートすると、合うほうの外観（ライトまたはダーク）ですぐに使われます。インポートしたテーマには一覧で **インポート済み** と表示されます。

catmail が読めるのは Alacritty（`.toml`）、kitty（`.conf`）、Ghostty、WezTerm（`.toml`）、Windows Terminal（`.json`）、iTerm2（`.itermcolors`）、foot（`.ini`）、Xresources、base16 と base24（`.yaml`）のカラースキームと、GPUI Kit のテーマ（`.json`）です。形式はファイル名ではなく中身から判別します。

## テーマフォルダ

インポートしたテーマは、catmail の[設定フォルダ](/ja/guides/data-locations/)にある `themes` フォルダにファイルとして保存されます。**テーマフォルダを開く** で開けます。テーマはそこで手で編集したり削除したりでき、catmail は起動時にこのフォルダを読み込みます。
