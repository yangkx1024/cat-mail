---
title: 在 macOS 上安裝
description: 在 Apple 晶片的 Mac 上安裝 catmail。
sidebar:
  label: macOS
---

需要 Apple 晶片的 Mac 與 macOS 12 以上系統（登入時自動開啟需要 macOS 13 以上）。

## 桌面應用

1. 從 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下載 `catmail-<版本>-aarch64.dmg`（磁碟映像檔已通過 Apple 簽章與公證）。
2. 開啟安裝檔，將 **catmail** 拖進「應用程式」。

### 更新

第二次開啟時，catmail 會詢問是否開啟自動檢查更新。發現新版本後會先顯示更新說明，經你確認再安裝。你也可以隨時從應用程式選單手動檢查。

## 命令列

下載 `catmail-<版本>-aarch64-macos.tar.gz`，將 `catmail` 放進 `PATH` 即可。

## 密碼存放

密碼與登入憑證儲存在 macOS 登入鑰匙圈中。

## 解除安裝

結束 catmail，從「應用程式」拖進垃圾桶即可。若想一併清除本機郵件與設定，請刪除 `~/Library/Application Support/net.yangkx.catmail`，並在「鑰匙圈存取」中刪除名為 `catmail` 的項目。
