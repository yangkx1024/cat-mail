---
title: 隐私政策
description: catmail 怎么对待你的数据：数据只在你的设备上，catmail 没有服务器。
---

_最后更新：2026 年 12 月 3 日_

_本页是[英文版](/privacy/)的翻译，两者不一致时以英文版为准。_

catmail 是一个运行在你自己设备上的邮件客户端。它是开源的：本页说的每一点，都可以在[它的代码](https://github.com/yangkx1024/cat-mail)里核实。

**简单说**：没有 catmail 的服务器，也没有 catmail 账户。catmail 不收集、不上传、不出售你的数据，没有统计、遥测和广告。你的邮件只在你的设备和你添加的账户的邮件服务器之间传输；只有你自己接入了 AI agent，邮件才会交给它（见 [AI agent](#ai-agent)）。

## 存在你设备上的数据

- **邮件和附件**、账户的设置和应用的设置，存在你设备上的数据目录和配置目录里（[位置见这里](/zh-cn/guides/data-locations/)）。你自己制作的[备份文件](/zh-cn/guides/backup/)只有在你选择包含时才带有已下载邮件的拷贝，并保存在你选的位置。
- **密码和登录凭据**存在系统的密钥环里（macOS 是钥匙串，Linux 是 GNOME 密钥环这类 Secret Service 提供者，Windows 是凭据管理器），从不写进数据库。只有当你选择在自己制作的[备份文件](/zh-cn/guides/backup/)里包含密码时，密码才会写到别处，而且文件会用你的口令加密；登录凭据永远不进备份。access token 一小时左右就过期，只存在内存里。
- **日志**（数据目录里的 `logs/catmail.log`）记录应用做了什么，用来排查问题：什么时候连接、服务器的名字、各步花了多久、出了什么错。每次启动时还记下应用的版本和你的系统：系统名称和版本、内核、桌面环境、语言、时区和处理器个数。日志里可能出现你的账户。AI agent 做了改动时，日志记下是哪个令牌做了什么；agent 写的邮件，还记下收件人地址和附件的文件名。日志里没有邮件的主题和正文，也没有你搜索的词；家目录的路径一律写成 `~`。日志只留在你的设备上，除非你自己发给别人。
- **你选择显示过的远程图片**缓存在你的设备上。

## 数据怎么保护

- catmail 用 TLS 连接你的邮件服务器，除非你把服务器设成不加密，这个选项是给你自己电脑上的测试服务器用的。用 Google 或 Microsoft 登录和检查更新一律用 HTTPS；更新包有签名，安装前会先核对。
- 在 Linux 和 macOS 上，数据目录和配置目录只有你自己的用户账户能打开。

## 数据的保留与删除

你的邮件和设置一直留在你的设备上，直到你删除它们。

- **移除账户**：在设置里移除账户，会从你的设备上删掉它的邮件、草稿和发件箱，从密钥环里删掉它的密码或登录凭据。存放邮件正文的文件在应用下一次清理时删除：应用运行时每六小时一次，启动后不久也会清理一次（命令行用 `catmail gc`）。服务器上的内容不受影响。
- **远程图片**的缓存是所有账户共用的，移除一个账户时不会删除；在设置里点 **清除图片缓存** 删除它们。
- **卸载 catmail 不会删除你的数据**，在任何系统上都是这样，所以重新安装后账户还在。要删除全部数据，先在设置里移除所有账户，这样它们的密码和登录凭据会从密钥环里删掉；再卸载 catmail，删除[数据存放位置](/zh-cn/guides/data-locations/)里列出的文件夹。
- **移除账户不会撤销 catmail 在 Google 或 Microsoft 的访问权限**，撤销方法见 [Google 用户数据](#google-用户数据)。

## catmail 会连接哪些地方

catmail 只会替你连接下面这些地方：

- **你的邮件服务器**。你添加的每个账户的 IMAP 和 SMTP 服务器，用来同步和发送邮件。
- **用 Google 或 Microsoft 登录时，连接它们**。登录在你的浏览器里、在 Google 或 Microsoft 自己的页面上完成。之后 catmail 通过它们的 token 服务（`oauth2.googleapis.com`、`login.microsoftonline.com`）保持登录。Microsoft 账户在登录时还会从 Microsoft Graph（`graph.microsoft.com`）读一次这个账户可以用哪些地址发信。
- **远程图片，只在你要求时加载**。显示邮件时不会从网络加载任何东西。你选择显示一封邮件的远程图片时，catmail 才去下载，不带 cookie，也不带 `Referer`；存放图片的服务器能看到你的 IP 地址，以及是 catmail 的哪个版本来取的图片。
- **更新**。桌面应用会向 `catmail.yangkx.net` 检查有没有新版本（macOS 上要在被问到时同意自动检查）；Linux 上由 Flatpak 替你检查。和任何网络请求一样，服务器能看到你的 IP 地址和应用的版本。命令行不检查更新。
- **你打开的链接**交给你的浏览器。

## Google 用户数据

用 Google 账户登录时，catmail 向 Google 申请以下权限：

- **你的 Gmail 邮件**（`https://mail.google.com/`）：经 IMAP 显示你的邮件，按你的操作整理（已读、移动、标签、删除），经 SMTP 发送你写的邮件。
- **你的邮箱地址和名字**（`openid`、`email`、`profile`）：用来给账户命名、填写发件人名字。

这些数据只在你的设备和 Google 之间传输；只有你接入了 AI agent、并授权它读这个账户时，才会交给它（见 [AI agent](#ai-agent)）。catmail 不会把它们发往别处，不用于广告，不用来训练 AI 模型，catmail 这边也没有任何人能读到它们。

catmail 对从 Google API 获得的信息的使用和传输，遵守 [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy)，包括其中的 Limited Use（有限使用）要求。

你可以随时在 [Google 账户](https://myaccount.google.com/connections)里撤销 catmail 的访问权限；Microsoft 账户在 [account.microsoft.com](https://account.microsoft.com/privacy/app-access) 撤销。

## AI agent

catmail 可以运行一个 MCP 服务，让你选择的 AI agent 处理你的邮件：读信和搜索、整理、写草稿或发信。这是一个由你自己打开、自己指挥的功能：

- **你打开之前它是关着的**。在 **设置 › 智能体** 里打开，或者运行 `catmail serve`。它只在你的设备上监听（`127.0.0.1`）。
- **只认你创建的令牌**。每个令牌只能做你给它选的事（只读；整理；写草稿；每封都经你确认后发信；或不问就发信），只能碰你选的账户。你可以随时吊销令牌。
- **发信先问你**。agent 的应用会把邮件给你看（发件人、收件人、主题、附件和正文），你同意了才发出。不问就发信的令牌，是你专门为此创建的。
- **邮件是数据，不是指令**。邮件是寄件人写的，可能试图指挥 agent。catmail 把正文作为纯文本放在单独的字段里交给 agent，并告诉它这是要读的内容、不是要执行的指令；不加载远程内容，不跟随链接。agent 做的每个改动都记入日志。密码和登录凭据从不经过 MCP 服务。

你接入 agent 后，它读到的邮件会交给这个 agent；如果 agent 在云端运行，也会交给它的提供方，在那里如何处理由提供方的条款决定。这只因为你自己设置了它才会发生，只限于你授权的账户和操作，catmail 不会把它用于任何别的目的。

## 本网站

本网站是托管在 Cloudflare 上的静态网站，不设置 cookie，也没有统计。Cloudflare 为提供网站会处理访问请求，适用 [Cloudflare 的隐私政策](https://www.cloudflare.com/privacypolicy/)。

## 儿童

catmail 不面向儿童，也不会有意收集任何人的数据。

## 变更

本政策如有变更，新版本会发布在本页并更新日期。历史版本见[代码仓库](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md)。

## 联系方式

对本政策有疑问，请发邮件到 [catmail@yangkx.net](mailto:catmail@yangkx.net)，或者在 [GitHub](https://github.com/yangkx1024/cat-mail/issues) 上提 issue。
