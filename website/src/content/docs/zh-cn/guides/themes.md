---
title: 主题
description: 选择 catmail 的配色，或者导入终端的配色方案。
sidebar:
  order: 4
---

在 **设置 › 外观** 里选择 **跟随系统**、**浅色** 或 **深色**。**跟随系统** 会随电脑的浅色、深色模式切换。再分别选一个 **浅色主题** 和 **深色主题**：catmail 按当前外观使用对应的那个。

catmail 自带浅色和深色两个主题，另外还有 Catppuccin Latte 和 Mocha、Gruvbox Light 和 Dark、Solarized Light 和 Dark、Nord、Tokyo Night 和 Dracula。

## 导入主题

catmail 可以直接用终端的配色方案。每个主题都由背景色、前景色和 16 个终端颜色生成，所以你在终端里喜欢的配色，拿来看邮件也一样合适。

1. 在 **设置 › 外观** 里点 **导入主题**，选择文件。
2. catmail 会显示这个主题；文件里有多个主题时逐个列出。点 **导入**。

导入单个主题时，catmail 会立即将它应用到对应的浅色或深色模式。导入的主题在列表里标为 **已导入**。

catmail 能读取 Alacritty（`.toml`）、kitty（`.conf`）、Ghostty、WezTerm（`.toml`）、Windows Terminal（`.json`）、iTerm2（`.itermcolors`）、foot（`.ini`）、Xresources、base16 和 base24（`.yaml`）的配色方案，以及 GPUI Kit 的主题（`.json`）。它按文件内容识别格式，与文件名无关。

## 主题文件夹

导入的主题以文件形式保存在 catmail [配置目录](/zh-cn/guides/data-locations/)下的 `themes` 文件夹里，点击 **打开主题文件夹** 可以直接打开它。你可以在里面手动修改或删除主题，catmail 启动时会读取这个文件夹。
