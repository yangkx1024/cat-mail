---
title: 佈景主題
description: 選擇 catmail 的配色，或匯入終端機的配色方案。
sidebar:
  order: 4
---

在 **設定 › 外觀** 中選擇 **跟隨系統**、**淺色** 或 **深色**。**跟隨系統** 會隨電腦的淺色、深色模式切換。再分別選一個 **淺色佈景主題** 和 **深色佈景主題**：catmail 會依目前的外觀使用對應的那一個。

catmail 內建淺色和深色兩個佈景主題，另外還有 Catppuccin Latte 和 Mocha、Gruvbox Light 和 Dark、Solarized Light 和 Dark、Nord、Tokyo Night 和 Dracula。

## 匯入佈景主題

catmail 可以直接使用終端機的配色方案。每個佈景主題都由背景色、前景色和 16 個終端機顏色產生，所以你在終端機裡喜歡的配色，拿來看郵件也一樣合適。

1. 在 **設定 › 外觀** 中點 **匯入佈景主題**，選擇檔案。
2. catmail 會顯示這個佈景主題；檔案裡有多個佈景主題時逐一列出。點 **匯入**。

匯入單個佈景主題時，catmail 會立即將它套用到相應的淺色或深色模式。匯入的佈景主題在清單中標示為 **已匯入**。

catmail 能讀取 Alacritty（`.toml`）、kitty（`.conf`）、Ghostty、WezTerm（`.toml`）、Windows Terminal（`.json`）、iTerm2（`.itermcolors`）、foot（`.ini`）、Xresources、base16 和 base24（`.yaml`）的配色方案，以及 GPUI Kit 的佈景主題（`.json`）。它依檔案內容辨識格式，與檔名無關。

## 佈景主題資料夾

匯入的佈景主題會以檔案形式儲存在 catmail [設定目錄](/zh-tw/guides/data-locations/)下的 `themes` 資料夾中，點選 **開啟佈景主題資料夾** 可以直接開啟它。你可以在裡面手動修改或刪除佈景主題，catmail 啟動時會讀取這個資料夾。
