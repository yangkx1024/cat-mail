---
title: 快速上手
description: 添加第一个邮箱账户，几分钟熟悉 catmail。
sidebar:
  order: 1
---

## 添加邮箱

第一次打开 catmail 时，选择登录方式：

- **Sign in with Google** 或 **Sign in with Microsoft**：在浏览器里登录，catmail 不会看到你的密码。
- **Sign in with password**：填写邮箱地址、密码和收发服务器（IMAP / SMTP）。Gmail、iCloud、QQ 邮箱和网易邮箱需要填写应用专用密码或授权码（见下文）。

确认收信和发信都正常后，catmail 才会保存这个账户。如果以后登录过期，侧栏底部会出现 **Sign in again** 提醒你重新登录。

:::note
在 Google 完成审核前，Google 浏览器登录仅对测试名单开放；在此之前，你可以先按下方步骤用应用专用密码直接登录 Gmail。部分 Microsoft 365 企业邮箱在发布者验证完成前可能需要管理员同意。
:::

## 常见邮箱开启应用专用密码 / 授权码

以下邮箱不允许在第三方客户端里直接使用网页登录密码，需要先开启 IMAP 并生成专供客户端使用的密码（或授权码），再填进 catmail 的密码框。

### Gmail

1. 如果还没开启两步验证，先前往 [Google 两步验证设置](https://myaccount.google.com/signinoptions/two-step-verification) 打开。
2. 打开 [Google 应用专用密码页面](https://myaccount.google.com/apppasswords)，输入名称（例如 `catmail`）并点创建。
3. 复制生成的 16 位密码（空格可忽略），在 catmail 里选 **Sign in with password** 填写：
   - 收信服务器（IMAP）：`imap.gmail.com`，端口 `993`，TLS
   - 发信服务器（SMTP）：`smtp.gmail.com`，端口 `465`，TLS（或端口 `587`，STARTTLS）

官方说明：[Google 帮助 — 使用应用专用密码登录](https://support.google.com/accounts/answer/185833)。

### iCloud 邮箱

1. 确认你的 Apple 账户已开启双重认证。
2. 登录 [account.apple.com](https://account.apple.com/)，进入 **登录与安全 › App 专用密码**，新建一个名为 `catmail` 的密码。
3. 复制生成的密码，在 catmail 里选 **Sign in with password**，用你的 `@icloud.com`（或 `@me.com` / `@mac.com`）地址登录：
   - 收信服务器（IMAP）：`imap.mail.me.com`，端口 `993`，TLS
   - 发信服务器（SMTP）：`smtp.mail.me.com`，端口 `587`，STARTTLS

官方说明：[Apple 支持 — 使用 App 专用密码登录](https://support.apple.com/102654)。

### QQ 邮箱

1. 在浏览器登录 [QQ 邮箱网页版](https://mail.qq.com/)，进入 **设置 › 账户**，下拉找到 **POP3/IMAP/SMTP/Exchange/CardDAV/CalDAV 服务**。
2. 开启 **IMAP/SMTP 服务**，按页面提示完成密保验证，复制生成的 16 位**授权码**（只显示一次）。
3. 在 catmail 里选 **Sign in with password**，密码栏填写该授权码：
   - 收信服务器（IMAP）：`imap.qq.com`，端口 `993`，TLS
   - 发信服务器（SMTP）：`smtp.qq.com`，端口 `465`，TLS（或端口 `587`，STARTTLS）

官方说明：[QQ 邮箱帮助中心](https://service.mail.qq.com/)。

### 网易邮箱（163 / 126 / yeah.net）

1. 在浏览器登录 [163 邮箱](https://mail.163.com/) 或 [126 邮箱](https://mail.126.com/)，点击顶部 **设置 › POP3/SMTP/IMAP**。
2. 开启 **IMAP/SMTP 服务**，按提示完成安全验证，复制生成的 16 位**授权密码**。
3. 在 catmail 里选 **Sign in with password**，密码栏填写该授权密码（126 或 yeah.net 邮箱把下面的 `163.com` 换成对应域名即可）：
   - 收信服务器（IMAP）：`imap.163.com`，端口 `993`，TLS
   - 发信服务器（SMTP）：`smtp.163.com`，端口 `465`，TLS

官方说明：[网易邮箱帮助中心](https://help.mail.163.com/)。

## 设置

管理账户、发件人地址、阅读偏好、主题外观和 AI 助手接入，都在 **Settings** 里（`Ctrl+,`，Mac 上是 `Cmd+,`）。

## 后台收信

关掉窗口后，catmail 会留在后台安静同步新邮件，并在系统托盘（Mac 上是菜单栏和 Dock）里显示未读数。你也可以在设置里打开开机自启。
