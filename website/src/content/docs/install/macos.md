---
title: Install on macOS
description: Install catmail on a Mac with Apple silicon.
sidebar:
  label: macOS
---

catmail needs a Mac with Apple silicon and macOS 12 or later. Opening at login needs macOS 13 or
later.

## The app

1. Download `catmail-<version>-aarch64.dmg` from
   [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest). It's signed and
   notarized by Apple.
2. Open it and drag **catmail** into **Applications**.

### Updates

The second time you open catmail, it asks whether to check for updates automatically. When a
new version is out, it shows what's new and installs it when you agree, usually as a small
download of just the changes. You can also check from the app menu.

## The command line

Download `catmail-<version>-aarch64-macos.tar.gz` and put `catmail` on your `PATH`.

## Passwords

Passwords and sign-in tokens are kept in your login keychain.

## Uninstall

Quit catmail and move it from **Applications** to the Trash. Your mail and settings are in
`~/Library/Application Support/net.yangkx.catmail`; delete that folder to remove them, and the
`catmail` items in Keychain Access to remove the passwords.
