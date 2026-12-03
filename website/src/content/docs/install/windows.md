---
title: Install on Windows
description: Install catmail on Windows 10 or 11, on x64 or ARM64.
sidebar:
  label: Windows
---

catmail runs on Windows 10 and later, on x64 and ARM64.

## The app

1. Download the installer for your PC from
   [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest):
   `catmail-<version>-x86_64-setup.exe` for x64, `catmail-<version>-aarch64-setup.exe` for ARM64.
2. Run it. catmail installs for your user only and doesn't need administrator rights. If your
   Windows 10 lacks the WebView2 runtime, the installer adds it first.

The installer isn't code-signed yet, so SmartScreen may stop it: choose **More info**, then
**Run anyway**.

### Updates

When a new version is out, catmail tells you. It downloads the update, usually just the changes,
and installs it when it restarts.

## The command line

Download `catmail-<version>-<arch>-windows.zip` and put `catmail.exe` on your `PATH`.

## Passwords

Passwords and sign-in tokens are kept in Windows Credential Manager.

## Uninstall

Uninstall catmail from **Settings › Apps › Installed apps**. Your mail, settings and passwords
are kept; your mail and settings are in `%APPDATA%\yangkx\catmail`.
