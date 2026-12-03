---
title: Install on Linux
description: Install catmail on Linux with Flatpak, or the command line on its own.
sidebar:
  label: Linux
---

catmail runs on x86_64 and aarch64.

## The app

Install it from catmail's own Flatpak repository:

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak installs the GNOME runtime it needs from Flathub too. Then start **catmail** from your
applications, or run `flatpak run net.yangkx.catmail`.

You can also download `catmail-<version>-<arch>.flatpak` from
[GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) and install it with
`flatpak install --user`. Both ways update the same way.

### Updates

The app updates with `flatpak update` and in your software center. When a new version is out,
catmail also tells you, and updates and restarts with one click.

### The command line in the Flatpak

The Flatpak includes the `catmail` command:

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## The command line on its own

Download `catmail-<version>-<arch>-linux.tar.gz` and put `catmail` on your `PATH`. It needs
glibc 2.35 or later (Ubuntu 22.04 and later distributions).

## Passwords

Passwords and sign-in tokens are kept by a Secret Service provider, such as GNOME Keyring or
KeePassXC. Most desktops come with one.

## Uninstall

```sh
flatpak uninstall --user net.yangkx.catmail
```

Your mail and settings stay in `~/.var/app/net.yangkx.catmail/`; add `--delete-data` to remove
them too.
