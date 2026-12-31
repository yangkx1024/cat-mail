---
title: Installation unter Linux
description: catmail unter Linux mit Flatpak installieren oder die Kommandozeile eigenständig nutzen.
sidebar:
  label: Linux
---

Läuft auf x86_64 und ARM64 (aarch64).

## Desktop-App

Installation über Flatpak:

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak lädt die benötigte GNOME-Laufzeitumgebung automatisch von Flathub herunter. Nach der Installation öffne **catmail** über dein Anwendungsmenü oder starte es mit `flatpak run net.yangkx.catmail`.

Du kannst auch `catmail-<version>-<arch>.flatpak` von [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) herunterladen und mit `flatpak install --user` installieren. Beide Varianten werden auf dieselbe Weise aktualisiert.

### Updates

catmail wird über `flatpak update` und deine Softwareverwaltung aktualisiert. Wenn eine neue Version erscheint, meldet sich auch die App selbst: Klicke auf **Update installieren** und danach auf **Zum Aktualisieren neu starten**.

### Kommandozeile im Flatpak

Das Flatpak enthält bereits den `catmail`-Befehl:

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## Eigenständige Kommandozeile

Lade `catmail-<version>-<arch>-linux.tar.gz` herunter und lege `catmail` in einem Ordner deines `PATH` ab. Erfordert glibc 2.35 oder neuer (Ubuntu 22.04 oder neuer oder eine entsprechend aktuelle Distribution).

## Passwörter

Passwörter und Anmelde-Tokens werden über den Linux Secret Service gespeichert (den Standard-Schlüsselbund deines Desktops, zum Beispiel GNOME Keyring oder KeePassXC). Die meisten Linux-Desktops bringen diesen bereits mit.

## Deinstallation

Entfernt die App, behält aber deine E-Mails und Einstellungen (in `~/.var/app/net.yangkx.catmail/`):

```sh
flatpak uninstall --user net.yangkx.catmail
```

Um auch deine E-Mails und Einstellungen zu entfernen:

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
