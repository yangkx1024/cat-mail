---
title: Download
description: Download catmail for Linux, macOS and Windows.
---

Every release is on [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest),
with a `SHA256SUMS` file to check the downloads against. Once installed, the app updates itself.

## Linux

x86_64 and aarch64, as a Flatpak:

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

The command line comes with it, and is also a separate download:
`catmail-<version>-<arch>-linux.tar.gz`. See [Install on Linux](/install/linux/).

## macOS

Apple silicon, macOS 12 or later: `catmail-<version>-aarch64.dmg`, signed and notarized. The
command line is `catmail-<version>-aarch64-macos.tar.gz`. See [Install on macOS](/install/macos/).

## Windows

x64 and ARM64, Windows 10 or later: `catmail-<version>-x86_64-setup.exe` or
`catmail-<version>-aarch64-setup.exe`. The command line is
`catmail-<version>-<arch>-windows.zip`. See [Install on Windows](/install/windows/).

## Source

catmail is open source, under the Apache 2.0 or MIT license, at your choice. To build it
yourself, see the [README](https://github.com/yangkx1024/cat-mail#构建).
