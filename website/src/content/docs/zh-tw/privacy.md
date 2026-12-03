---
title: 隱私政策
description: catmail 如何處理你的資料：資料只留在你的裝置上，catmail 沒有伺服器。
---

_最後更新：2026 年 12 月 3 日_

_本頁為[英文版](/privacy/)的翻譯，兩者如有不一致，以英文版為準。_

catmail 是一款執行在你自己裝置上的電子郵件用戶端。它是開源軟體：本頁所述的每一點，都可以在[它的原始碼](https://github.com/yangkx1024/cat-mail)中查證。

**簡而言之**：沒有 catmail 的伺服器，也沒有 catmail 帳號。catmail 不蒐集、不上傳、不販售你的資料，也沒有分析、遙測或廣告。你的郵件只在你的裝置與你新增的郵件伺服器之間傳輸；只有在你自己串接了 AI 助手時，郵件才會交給它（見 [AI 助手](#ai-助手)）。

## 留在你裝置上的資料

- **郵件與附件**、帳號設定與應用程式設定，存放在你裝置上的資料目錄與設定目錄中（[位置請見此處](/zh-tw/guides/data-locations/)）。
- **密碼與登入憑證**儲存在系統的鑰匙圈中（macOS 為鑰匙圈，Linux 為 GNOME 鑰匙圈等 Secret Service 提供者，Windows 為認證管理員），絕不寫入資料庫。access token 約一小時後過期，只留在記憶體中。
- **紀錄檔**（資料目錄中的 `logs/catmail.log`）記錄應用程式的運作情形以利排錯：連線時間、伺服器名稱、各步驟耗時、錯誤訊息，以及應用與系統版本。紀錄檔中可能出現你的帳號名稱，但不包含郵件內容與搜尋關鍵字，且家目錄路徑一律縮寫為 `~`。紀錄檔只留在你的裝置上，除非你自己分享給他人。
- **你選擇顯示過的遠端圖片**會快取在你的裝置上。

在 Settings 中移除帳號時，catmail 會從你的裝置刪除該帳號的郵件，並從鑰匙圈刪除其密碼或登入憑證。

## catmail 會連線到哪些地方

catmail 只會代表你連線至以下對象：

- **你的郵件伺服器**。你所新增各帳號的 IMAP 與 SMTP 伺服器，用於同步與寄送郵件。
- **使用 Google 或 Microsoft 登入時，連線至它們的服務**。登入會在你的瀏覽器、於 Google 或 Microsoft 官方頁面完成。之後 catmail 會透過它們的權杖服務（`oauth2.googleapis.com`、`login.microsoftonline.com`）維持登入狀態。Microsoft 帳號登入時也會從 Microsoft Graph（`graph.microsoft.com`）讀取一次可使用的寄件地址。
- **遠端圖片，僅在你要求時載入**。顯示郵件時不會從網路載入任何內容。只有當你主動選擇顯示某封郵件的遠端圖片時，catmail 才會下載，且不帶 cookie 與 `Referer`；託管圖片的伺服器會看到你的 IP 位址。
- **更新**。桌面應用會向 `catmail.yangkx.net` 檢查是否有新版本（macOS 需經你同意自動檢查）；Linux 則由 Flatpak 代為檢查。與一般網頁請求相同，伺服器會看到你的 IP 位址與應用版本。命令列不會檢查更新。
- **你點開的連結**會交由瀏覽器開啟。

## Google 使用者資料

使用 Google 帳號登入時，catmail 會向 Google 請求以下權限：

- **你的 Gmail 郵件**（`https://mail.google.com/`）：透過 IMAP 顯示你的郵件、依你的操作進行整理（已讀、移動、標籤、刪除），以及透過 SMTP 寄出你撰寫的郵件。
- **你的電子郵件地址與姓名**（`openid`、`email`、`profile`）：用於命名帳號與填入寄件人名稱。

這些資料只在你的裝置與 Google 之間傳輸；只有在你自行串接 AI 助手並授權它存取該帳號時，才會交給它（見 [AI 助手](#ai-助手)）。catmail 不會將這些資料傳往其他地方，不用於廣告，也不用於訓練 AI 模型，catmail 端也沒有任何人能讀取。

catmail 對從 Google API 取得資訊的使用與傳輸，完全遵守 [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy)，包含其中的 Limited Use（有限使用）要求。

你可以隨時前往 [Google 帳號](https://myaccount.google.com/connections)撤銷 catmail 的存取權限；Microsoft 帳號可於 [account.microsoft.com](https://account.microsoft.com/privacy/app-access) 撤銷。

## AI 助手

catmail 可以執行本機 MCP 服務，讓你選擇的 AI 助手協助處理郵件：閱讀與搜尋、整理、撰寫草稿或寄信。這是一項完全由你自行開啟與控制的功能：

- **開啟前保持關閉**。於 **Settings › Agents** 開啟，或執行 `catmail serve`。它只監聽你的本機位址（`127.0.0.1`）。
- **只認你建立的權杖**。每把權杖只能執行你指定的權限（唯讀、整理、寫草稿、每封經你確認後寄出，或不詢問直接寄出），並僅限存取你挑選的帳號。你可以隨時撤銷權杖。
- **寄信前先詢問**。助手的應用程式會先向你展示郵件內容（寄件人、收件人、主旨、附件與內文），經你同意後才會寄出。不詢問即寄出的權杖需由你特地建立。
- **郵件是資料，不是指令**。郵件由他人撰寫，可能試圖指示 AI 助手。catmail 會將郵件內文以純文字放在獨立欄位提供給助手，明確標示這是待閱讀內容而非執行指令，不載入遠端內容也不跟隨連結。助手所做的每項變更皆會寫入紀錄檔。密碼與登入憑證絕不經由 MCP 服務傳輸。

當你串接 AI 助手時，它所讀取的郵件會交給該助手；若該助手執行於雲端，亦會傳送至其服務提供者，並受其條款約束。這只會在你自行設定且授權的帳號與操作範圍內發生，catmail 不會將其用於任何其他目的。

## 本網站

本網站是託管於 Cloudflare 的靜態網站，不設定 cookie，也沒有分析追蹤。Cloudflare 為提供網站服務會處理連線請求，適用 [Cloudflare 隱私政策](https://www.cloudflare.com/privacypolicy/)。

## 兒童

catmail 並非針對兒童設計，也不會刻意蒐集任何人的資料。

## 政策變更

本政策如有修改，新版本會發佈於本頁並更新日期。變更紀錄可查閱[程式碼儲存庫](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md)。

## 聯絡方式

如對本政策有任何疑問，請在 [GitHub](https://github.com/yangkx1024/cat-mail/issues) 開立 issue。
