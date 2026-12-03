---
title: はじめに
description: 最初のメールアカウントを追加し、catmail の基本操作を確認します。
sidebar:
  order: 1
---

## アカウントを追加する

初めて catmail を開くと、サインイン方法を選べます：

- **Sign in with Google** または **Sign in with Microsoft**：ブラウザで安全にサインインします。catmail がパスワードを知ることはありません。
- **Sign in with password**：メールアドレス、パスワード、送受信サーバー（IMAP / SMTP）を入力して接続します。Gmail、iCloud、QQ メール、NetEase メール（163 / 126）ではアプリパスワードまたは認証コードを使用してください（下記参照）。

受信・送信の両方で接続を確認できてからアカウントが保存されます。後日サインインが切れた場合は、サイドバー下部に **Sign in again** と表示されます。

:::note
Google の審査が完了するまで、Google のブラウザサインインはテストユーザーのみ利用できます。それまでは下記のアプリパスワードで Gmail をすぐにご利用いただけます。一部の Microsoft 365 組織アカウントでは、発行元の確認が終わるまで管理者の同意が必要な場合があります。
:::

## 主なメールサービスのアプリパスワード設定

多くのメールサービスでは、他社製メールアプリに通常のログインパスワードをそのまま入力できません。IMAP を有効にしてアプリパスワード（または認証コード）を発行し、catmail のパスワード欄に貼り付けてください。

### Gmail

1. まだ有効でない場合は、[Google 2 段階認証プロセス](https://myaccount.google.com/signinoptions/two-step-verification) をオンにします。
2. [Google アプリパスワード](https://myaccount.google.com/apppasswords) を開き、`catmail` などの名前を入力して作成します。
3. 表示された 16 文字のパスワード（スペースは無視して構いません）をコピーし、catmail の **Sign in with password** に貼り付けます：
   - 受信サーバー（IMAP）：`imap.gmail.com`、ポート `993`、TLS
   - 送信サーバー（SMTP）：`smtp.gmail.com`、ポート `465`、TLS（またはポート `587`、STARTTLS）

公式ガイド：[Google ヘルプ — アプリパスワードでログインする](https://support.google.com/accounts/answer/185833)。

### iCloud メール

1. Apple Account の 2 ファクタ認証がオンになっていることを確認します。
2. [account.apple.com](https://account.apple.com/) にサインインし、**サインインとセキュリティ › アプリ用パスワード** から `catmail` 用のパスワードを作成します。
3. 生成されたパスワードをコピーし、catmail の **Sign in with password** で `@icloud.com`（または `@me.com` / `@mac.com`）アドレスと一緒に貼り付けます：
   - 受信サーバー（IMAP）：`imap.mail.me.com`、ポート `993`、TLS
   - 送信サーバー（SMTP）：`smtp.mail.me.com`、ポート `587`、STARTTLS

公式ガイド：[Apple サポート — アプリ用パスワードを使ってサインインする](https://support.apple.com/102654)。

### QQ メール

1. ブラウザで [QQ メール](https://mail.qq.com/) にログインし、**设置 › 账户**（設定 › アカウント）を開いて **POP3/IMAP/SMTP** 項目へスクロールします。
2. **IMAP/SMTP** をオンにして本人確認を完了し、表示された 16 文字の認証コード（**授权码**）をコピーします。
3. catmail の **Sign in with password** でパスワード欄に認証コードを貼り付けます：
   - 受信サーバー（IMAP）：`imap.qq.com`、ポート `993`、TLS
   - 送信サーバー（SMTP）：`smtp.qq.com`、ポート `465`、TLS（またはポート `587`、STARTTLS）

公式ヘルプ：[QQ メールヘルプセンター](https://service.mail.qq.com/)。

### NetEase メール（163 / 126 / yeah.net）

1. ブラウザで [163 メール](https://mail.163.com/) または [126 メール](https://mail.126.com/) にログインし、上部の **设置 › POP3/SMTP/IMAP** を開きます。
2. **IMAP/SMTP** をオンにして本人確認を完了し、発行された 16 文字の認証パスワード（**授权密码**）をコピーします。
3. catmail の **Sign in with password** でパスワード欄に貼り付けます（126 や yeah.net の場合は下の `163.com` を対応するドメインに置き換えてください）：
   - 受信サーバー（IMAP）：`imap.163.com`、ポート `993`、TLS
   - 送信サーバー（SMTP）：`smtp.163.com`、ポート `465`、TLS

公式ヘルプ：[NetEase メールヘルプセンター](https://help.mail.163.com/)。

## 設定

アカウント、差出人アドレス、閲覧設定、テーマ、AI アシスタント連携はすべて **Settings**（`Ctrl+,`、Mac は `Cmd+,`）にまとまっています。

## バックグラウンド同期

ウィンドウを閉じても catmail は裏で静かに新着メールを同期し、システムトレイ（Mac はメニューバーと Dock）に未読件数を表示します。ログイン時に自動起動する設定も選べます。
