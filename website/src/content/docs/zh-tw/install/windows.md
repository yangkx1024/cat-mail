---
title: 在 Windows 上安裝
description: 在 Windows 10 或 11（x64 / ARM64）上安裝 catmail。
sidebar:
  label: Windows
---

支援 Windows 10 與 11，提供 x64 與 ARM64 版本。

## 桌面應用

1. 從 [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) 下載安裝程式：一般電腦選 `catmail-<版本>-x86_64-setup.exe`，ARM64 電腦選 `catmail-<版本>-aarch64-setup.exe`。
2. 執行安裝程式。只會安裝給目前使用者，不需管理員權限。若 Windows 10 缺少 WebView2（用於算繪郵件內文的 Microsoft 網頁元件），安裝程式會自動補裝。

由於安裝程式目前尚未加上程式碼簽章（以 Windows 開發者憑證簽章），Windows SmartScreen 可能會顯示警告：點選「其他資訊」，再點選「仍要執行」。

### 更新

有新版本時，catmail 會提示你。點 **安裝更新** 下載新版本，再點 **重新啟動以更新** 完成升級。

## 命令列

下載 `catmail-<版本>-<架構>-windows.zip`，將 `catmail.exe` 放進 `PATH` 即可。

## 密碼存放

密碼與登入憑證儲存在 Windows 認證管理員中。

## 解除安裝

前往「設定 › 應用程式 › 已安裝的應用程式」解除安裝 catmail。解除安裝不會刪除你的郵件、設定與密碼；本機檔案位於 `%APPDATA%\yangkx\catmail`。
