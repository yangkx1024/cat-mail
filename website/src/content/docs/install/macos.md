---
title: Install on macOS
description: Install catmail on an Apple silicon Mac.
sidebar:
  label: macOS
---

Requires an Apple silicon Mac running macOS 12 or later (opening at login requires macOS 13 or later).

## Desktop app

1. Download `catmail-<version>-aarch64.dmg` from [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest). The disk image is signed and notarized by Apple.
2. Open the file and drag **catmail** into **Applications**.

### Updates

On your second launch, catmail asks whether to check for updates automatically. When a new version is ready, it shows the release notes and installs only after you confirm. You can also check anytime from the app menu.

## Command line

Download `catmail-<version>-aarch64-macos.tar.gz` and put `catmail` on your `PATH`.

## Passwords

Passwords and sign-in tokens are stored in your macOS login keychain.

## Uninstall

Quit catmail and move it from **Applications** to the Trash. To remove your local mail and settings too, delete `~/Library/Application Support/net.yangkx.catmail`, and delete the `catmail` items in Keychain Access to clear saved passwords.
