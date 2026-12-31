---
title: Installation unter macOS
description: catmail auf einem Mac mit Apple Silicon installieren.
sidebar:
  label: macOS
---

Erfordert einen Mac mit Apple Silicon und macOS 12 oder neuer (für **Bei Anmeldung öffnen** ist macOS 13 oder neuer erforderlich).

## Desktop-App

1. Lade `catmail-<version>-aarch64.dmg` von [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) herunter. Das Disk-Image ist von Apple signiert und beglaubigt.
2. Öffne die Datei und ziehe **catmail** in den Ordner **Programme**.

### Updates

Beim zweiten Start fragt catmail, ob automatisch nach Updates gesucht werden soll. Wenn eine neue Version bereitsteht, zeigt es die Versionshinweise an und installiert erst nach deiner Bestätigung. Du kannst auch jederzeit über das App-Menü suchen.

## Kommandozeile

Lade `catmail-<version>-aarch64-macos.tar.gz` herunter und lege `catmail` in deinem `PATH` ab.

## Passwörter

Passwörter und Anmelde-Tokens werden in deinem macOS-Anmeldeschlüsselbund gespeichert.

## Deinstallation

Beende catmail und bewege es aus **Programme** in den Papierkorb. Um auch lokale E-Mails und Einstellungen zu entfernen, lösche `~/Library/Application Support/net.yangkx.catmail` und entferne die `catmail`-Einträge in der Schlüsselbundverwaltung, um gespeicherte Passwörter zu löschen.
