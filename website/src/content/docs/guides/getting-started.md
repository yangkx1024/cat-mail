---
title: Getting started
description: Add your first email account and find your way around catmail.
sidebar:
  order: 1
---

## Add an account

The first time you open catmail, pick how to sign in:

- **Sign in with Google** or **Sign in with Microsoft** opens your browser to log in safely — catmail never sees your password.
- **Sign in with password** lets you connect any email account with your address, password, and mail servers (incoming IMAP and outgoing SMTP servers). For Gmail, iCloud, QQ Mail and NetEase Mail, use an app password or authorization code (see below).

catmail only saves the account after checking that both receiving and sending work. If a sign-in ever expires later, **Sign in again** appears at the bottom of the sidebar. If the server stops accepting a password, **Enter password** appears.

:::note
Google sign-in is limited to test users while Google reviews catmail. Until then, you can connect Gmail right away with an app password below. Some Microsoft 365 work accounts may need an admin's approval until Microsoft completes publisher verification (verifying the app developer's identity).
:::

## App passwords for common providers

Many providers don't accept your regular account password in third-party mail apps. Instead, turn on IMAP access (so third-party mail apps can sync your mail) and generate an app password (or authorization code) to paste into catmail's password field.

### Gmail

1. Turn on [Google 2-Step Verification](https://myaccount.google.com/signinoptions/two-step-verification) if it isn't enabled yet.
2. Open [Google App Passwords](https://myaccount.google.com/apppasswords), enter a name such as `catmail`, and click **Create**.
3. Copy the 16-character password (spaces don't matter) and paste it into **Sign in with password** in catmail:
   - Incoming (IMAP): `imap.gmail.com`, port `993`, TLS (encrypted)
   - Outgoing (SMTP): `smtp.gmail.com`, port `465`, TLS (or port `587`, STARTTLS)

More details: [Google Help — Sign in with app passwords](https://support.google.com/accounts/answer/185833).

### iCloud Mail

1. Make sure two-factor authentication is on for your Apple Account.
2. Open [account.apple.com](https://account.apple.com/), go to **Sign-In and Security › App-Specific Passwords**, and create a password named `catmail`.
3. Copy the generated password and paste it into **Sign in with password** in catmail using your `@icloud.com` (or `@me.com` / `@mac.com`) address:
   - Incoming (IMAP): `imap.mail.me.com`, port `993`, TLS
   - Outgoing (SMTP): `smtp.mail.me.com`, port `587`, STARTTLS

More details: [Apple Support — Sign in using app-specific passwords](https://support.apple.com/102654).

### QQ Mail

1. Sign in to [QQ Mail](https://mail.qq.com/) in your browser, open **Settings › Account** (**设置 › 账户**), and scroll to **POP3/IMAP/SMTP**.
2. Enable **IMAP/SMTP**, complete the security verification, and copy the 16-character authorization code (**授权码**).
3. Paste that code as the password in **Sign in with password** in catmail:
   - Incoming (IMAP): `imap.qq.com`, port `993`, TLS
   - Outgoing (SMTP): `smtp.qq.com`, port `465`, TLS (or port `587`, STARTTLS)

More details: [QQ Mail Help Center](https://service.mail.qq.com/).

### NetEase Mail (163 / 126 / yeah.net)

1. Sign in to [163 Mail](https://mail.163.com/) or [126 Mail](https://mail.126.com/) in your browser, and open **Settings › POP3/SMTP/IMAP** (**设置 › POP3/SMTP/IMAP**).
2. Enable **IMAP/SMTP**, complete verification, and copy the 16-character authorization password (**授权密码**).
3. Paste that code as the password in **Sign in with password** in catmail (replace `163.com` with `126.com` or `yeah.net` if needed):
   - Incoming (IMAP): `imap.163.com`, port `993`, TLS
   - Outgoing (SMTP): `smtp.163.com`, port `465`, TLS

More details: [NetEase Mail Help Center](https://help.mail.163.com/).

## Settings

Accounts, sender addresses, reading preferences, rules, themes, and AI agent access are all in **Settings** (`Ctrl+,`, or `Cmd+,` on a Mac).

## Background sync

Close the window and catmail stays quietly in the background to keep your mail up to date, showing your unread count in the system tray (or the menu bar and Dock on a Mac). You can also have it start when you log in.
