---
title: 快速上手
description: 新增第一個電子郵件帳號，快速熟悉 catmail。
sidebar:
  order: 1
---

## 新增帳號

第一次開啟 catmail 時，選擇登入方式：

- **Sign in with Google** 或 **Sign in with Microsoft**：在瀏覽器中安全登入，catmail 不會看到你的密碼。
- **Sign in with password**：輸入電子郵件地址、密碼與收發伺服器（IMAP / SMTP）。Gmail、iCloud、QQ 信箱與網易信箱請使用應用程式密碼或授權碼（見下方說明）。

確認收信與寄信皆正常後，catmail 才會儲存此帳號。日後若登入失效，側欄底部會出現 **Sign in again** 提醒你重新登入。

:::note
在 Google 完成審核前，Google 瀏覽器登入僅開放給測試名單；在此之前，可以先依下方步驟使用應用程式密碼登入 Gmail。部分 Microsoft 365 組織帳號在發佈者驗證完成前可能需要管理員同意。
:::

## 常見信箱啟用應用程式密碼 / 授權碼

以下信箱不允許在第三方郵件應用中直接使用主密碼，需要先啟用 IMAP 並產生專供用戶端使用的密碼（或授權碼），再填入 catmail 的密碼欄。

### Gmail

1. 若尚未啟用兩步驟驗證，請先前往 [Google 兩步驟驗證設定](https://myaccount.google.com/signinoptions/two-step-verification) 開啟。
2. 前往 [Google 應用程式密碼頁面](https://myaccount.google.com/apppasswords)，輸入名稱（例如 `catmail`）並建立密碼。
3. 複製產生的 16 碼密碼（空白可忽略），在 catmail 選擇 **Sign in with password** 填入：
   - 收信伺服器（IMAP）：`imap.gmail.com`，連接埠 `993`，TLS
   - 寄信伺服器（SMTP）：`smtp.gmail.com`，連接埠 `465`，TLS（或連接埠 `587`，STARTTLS）

官方說明：[Google 說明 — 使用應用程式密碼登入](https://support.google.com/accounts/answer/185833)。

### iCloud 郵件

1. 確認你的 Apple 帳號已開啟雙重認證。
2. 登入 [account.apple.com](https://account.apple.com/)，前往 **登入與安全性 › App 專用密碼**，建立一組名為 `catmail` 的密碼。
3. 複製產生的密碼，在 catmail 選擇 **Sign in with password**，以你的 `@icloud.com`（或 `@me.com` / `@mac.com`）地址登入：
   - 收信伺服器（IMAP）：`imap.mail.me.com`，連接埠 `993`，TLS
   - 寄信伺服器（SMTP）：`smtp.mail.me.com`，連接埠 `587`，STARTTLS

官方說明：[Apple 支援 — 使用 App 專用密碼登入](https://support.apple.com/102654)。

### QQ 信箱

1. 在瀏覽器登入 [QQ 信箱網頁版](https://mail.qq.com/)，前往 **設定 › 帳戶**（设置 › 账户），向下捲動找到 **POP3/IMAP/SMTP** 服務區塊。
2. 開啟 **IMAP/SMTP 服務**，依提示完成安全驗證後，複製產生的 16 碼**授權碼**（只顯示一次）。
3. 在 catmail 選擇 **Sign in with password**，密碼欄填入該授權碼：
   - 收信伺服器（IMAP）：`imap.qq.com`，連接埠 `993`，TLS
   - 寄信伺服器（SMTP）：`smtp.qq.com`，連接埠 `465`，TLS（或連接埠 `587`，STARTTLS）

官方說明：[QQ 信箱幫助中心](https://service.mail.qq.com/)。

### 網易信箱（163 / 126 / yeah.net）

1. 在瀏覽器登入 [163 信箱](https://mail.163.com/) 或 [126 信箱](https://mail.126.com/)，點選上方 **設定 › POP3/SMTP/IMAP**（设置 › POP3/SMTP/IMAP）。
2. 開啟 **IMAP/SMTP 服務**，完成驗證後複製產生的 16 碼**授權密碼**。
3. 在 catmail 選擇 **Sign in with password**，密碼欄填入該授權密碼（126 或 yeah.net 信箱將下方 `163.com` 換成對應網域即可）：
   - 收信伺服器（IMAP）：`imap.163.com`，連接埠 `993`，TLS
   - 寄信伺服器（SMTP）：`smtp.163.com`，連接埠 `465`，TLS

官方說明：[網易信箱幫助中心](https://help.mail.163.com/)。

## 設定

管理帳號、寄件地址、閱讀偏好、佈景主題與 AI 助手串接，都在 **Settings** 中（`Ctrl+,`，Mac 為 `Cmd+,`）。

## 背景收信

關閉視窗後，catmail 會留在背景安靜同步新郵件，並在系統匣（Mac 為選單列與 Dock）顯示未讀數。你也可以在設定中開啟登入時自動啟動。
