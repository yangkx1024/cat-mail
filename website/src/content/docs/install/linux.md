---
title: Install on Linux
description: Install catmail on Linux with Flatpak, or use the command line on its own.
sidebar:
  label: Linux
---

Works on x86_64 and ARM64 (aarch64).

## Desktop app

Install with Flatpak:

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak pulls in the GNOME runtime it needs from Flathub automatically. Once installed, open **catmail** from your app launcher or run `flatpak run net.yangkx.catmail`.

You can also download `catmail-<version>-<arch>.flatpak` from [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) and install it with `flatpak install --user`. Both update the same way.

### Updates

catmail updates through `flatpak update` and your software center. When a new version comes out, the app also lets you know: click **Install update**, then **Restart to update**.

### Command line inside Flatpak

The Flatpak already includes the `catmail` command:

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## Standalone command line

Download `catmail-<version>-<arch>-linux.tar.gz` and put `catmail` somewhere on your `PATH`. Needs glibc 2.35 or later (Ubuntu 22.04 or newer, or another distribution as recent).

## Passwords

Passwords and sign-in tokens are stored using Linux's Secret Service (your desktop's standard credential store, such as GNOME Keyring or KeePassXC). Most Linux desktops include one already.

## Uninstall

Remove the app while keeping your mail and settings (in `~/.var/app/net.yangkx.catmail/`):

```sh
flatpak uninstall --user net.yangkx.catmail
```

To remove your mail and settings as well:

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
