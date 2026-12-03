---
title: Install on Windows
description: Install catmail on Windows 10 or 11 (x64 or ARM64).
sidebar:
  label: Windows
---

Works on Windows 10 and 11, for both x64 and ARM64 PCs.

## Desktop app

1. Download the installer from [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest): `catmail-<version>-x86_64-setup.exe` for most PCs, or `catmail-<version>-aarch64-setup.exe` for ARM64.
2. Run it. catmail installs for your user only, with no administrator prompt. If Windows 10 is missing WebView2, the installer adds it for you.

Because the installer isn't code-signed yet, Windows SmartScreen may show a warning: click **More info**, then **Run anyway**.

### Updates

When a new version is out, catmail lets you know, downloads the update in the background, and applies it when you restart the app.

## Command line

Download `catmail-<version>-<arch>-windows.zip` and put `catmail.exe` on your `PATH`.

## Passwords

Passwords and sign-in tokens are stored in Windows Credential Manager.

## Uninstall

Uninstall catmail from **Settings › Apps › Installed apps**. Your mail, settings and passwords stay untouched; local files live in `%APPDATA%\yangkx\catmail`.
