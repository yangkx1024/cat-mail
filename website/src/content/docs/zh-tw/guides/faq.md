---
title: 常見問題
description: 關於 catmail 的常見問題。
sidebar:
  order: 10
---

## catmail 是基於 Electron 開發的嗎？

不是。catmail 使用 Rust 與各系統原生介面工具包打造（Linux 上為 GTK 4，macOS 上為 AppKit，Windows 上為 Win32），僅在檢視郵件內文時使用系統內建的 WebView（`WebKitGTK`、`WKWebView` 或 `WebView2`），不內嵌 Chromium。

## catmail 支援哪些郵件服務商？

catmail 支援任何標準 IMAP 與 SMTP 郵件伺服器。Google（Gmail、Google Workspace）與 Microsoft（Outlook.com、Microsoft 365）支援瀏覽器 OAuth 2.0 登入，Gmail 標籤會原樣保留；iCloud 郵件、QQ 郵箱、網易郵箱等可透過應用程式密碼或授權碼連線，請見[快速上手](/zh-tw/guides/getting-started/)。

## catmail 可以串接 Claude Code、Codex 或 Cursor 等 AI 代理程式嗎？

可以。catmail 內建僅監聽本機 `127.0.0.1` 的模型上下文協定（MCP）伺服器，預設關閉，讓你不必更換服務商，也不必將憑證交給雲端服務，就能把傳統的 IMAP / SMTP、Gmail 或 Outlook 信箱安全串接 AI 代理程式。你可以為每個代理程式建立獨立權杖，限制可存取的帳號與從唯讀到寄信的五種權限層級，且預設寄信前需經你確認，請見 [AI 代理程式（MCP）](/zh-tw/guides/ai-agents/)。

## catmail 支援離線使用與中文全文搜尋嗎？

支援。同步下來的郵件會儲存在本機 SQLite 資料庫中，離線時依然可以閱讀、整理與全文搜尋（支援英文、中文、日文與韓文內文）。離線期間的操作會排入本機佇列，恢復連線後自動同步到伺服器。

## catmail 支援多信箱聚合資料夾、會話檢視與三欄版面嗎？

支援。你可以依需求新增多個信箱帳號，側欄頂端的 **聚合資料夾** 會整合各帳號的資料夾與 Gmail 標籤，方便集中處理。同一討論串的郵件預設依會話歸併（可在 **設定 › 閱讀** 中關閉），讀信區會顯示同會話的較早與較新郵件並自動收折尾端引用。讀信區預設隨選信展開與收合，也可以在 **設定 › 閱讀** 中開啟 **始終顯示讀信區** 維持三欄常駐；視窗會記住大小、位置與各欄寬度。

## catmail 包含行事曆、聯絡人管理或 PGP 加密嗎？

不包含。catmail 專注於輕快、本機優先的電子郵件體驗，並提供[命令列工具](/zh-tw/guides/command-line/)與本機 [MCP 支援](/zh-tw/guides/ai-agents/)，不內建行事曆、RSS 閱讀器或 PGP/S/MIME 加密功能。

## 我的郵件會經過 catmail 的伺服器嗎？

不會。catmail 沒有伺服器：它直接連線到你的郵件服務商，郵件、設定和紀錄檔都存在[你的裝置上](/zh-tw/guides/data-locations/)。它會連線到哪些地方，都列在[隱私權政策](/zh-tw/privacy/)中。

## 無法使用 Google 登入

Google 審核 catmail 期間，只有測試使用者能使用 Google 登入。在那之前，可以用應用程式密碼新增 Gmail，請見[快速上手](/zh-tw/guides/getting-started/#gmail)。

## Gmail 的標籤顯示成資料夾

Gmail 允許 IMAP 存取「所有郵件」時，catmail 會把 Gmail 的標籤顯示在 **標籤** 下。不允許時，側邊欄會提示你，標籤會顯示成資料夾。請在 Gmail 的設定中開啟 **標籤** 分頁，為「所有郵件」勾選 **在 IMAP 中顯示**。

## 郵件中的圖片沒有顯示

開啟郵件時，catmail 不會從網路載入任何內容：遠端圖片可以讓寄件人知道你何時、在哪裡讀了信。要看圖片，請在郵件中選擇 **顯示遠端圖片**。

## 關了視窗，catmail 還在執行

這是 **關閉視窗後在背景繼續執行**，預設開啟：catmail 會留在系統匣或選單列，繼續同步郵件、通知新郵件。要結束，請使用系統匣選單或按 `Ctrl+Q`（Mac 上是 `Cmd+Q`），也可以在 **設定 › 一般** 中關閉這一項。

## 命令列提示另一個 catmail 正在使用這個資料夾

同一時間只能有一個 catmail 開啟你的郵件資料夾，這表示應用程式已經在執行了（可能在背景）。請先結束應用程式，或讓指令碼透過 [MCP](/zh-tw/guides/ai-agents/) 呼叫執行中的應用程式。`catmail mcp token` 任何時候都能使用。

## 寄件匣中的郵件顯示「未確認是否送達」

郵件已經交給郵件伺服器，但伺服器確認之前連線就中斷了，所以它可能已經送達。catmail 絕不會自行重寄，以免對方收到兩封。請先向收件人確認，再選擇 **標記為已寄出**；沒收到就選擇 **重新寄出**。

## Linux 上 catmail 無法儲存密碼

catmail 透過 Linux 的 Secret Service 鑰匙圈協定把密碼存在桌面環境的鑰匙圈中。大多數桌面環境都已內建；精簡的系統上可以安裝 GNOME 鑰匙圈，或 KeePassXC（並開啟它的 Secret Service 整合）。

## Windows 對安裝程式顯示警告

安裝程式目前尚未加上程式碼簽章，SmartScreen 可能會顯示警告：點選「其他資訊」，再點選「仍要執行」。請見[在 Windows 上安裝](/zh-tw/install/windows/)。

## 遇到問題要去哪裡回報？

請在 [GitHub](https://github.com/yangkx1024/cat-mail/issues) 上提出 issue。附上[資料目錄](/zh-tw/guides/data-locations/)中的紀錄檔 `logs/catmail.log` 會很有幫助。紀錄檔中沒有郵件內容，但可能包含你的電子郵件地址，附上之前請先看過一遍。
