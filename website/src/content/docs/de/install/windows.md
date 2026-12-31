---
title: Installation unter Windows
description: catmail unter Windows 10 oder 11 (x64 oder ARM64) installieren.
sidebar:
  label: Windows
---

Läuft unter Windows 10 und 11 auf x64- und ARM64-PCs.

## Desktop-App

1. Lade den Installer von [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) herunter: `catmail-<version>-x86_64-setup.exe` für die meisten PCs oder `catmail-<version>-aarch64-setup.exe` für ARM64.
2. Führe ihn aus. catmail installiert sich nur für dein Benutzerkonto, ohne Administratorabfrage. Falls unter Windows 10 WebView2 fehlt (Microsofts Webkomponente zum Anzeigen von Nachrichtentexten), installiert der Installer es automatisch mit.

Da der Installer noch nicht codesigniert ist (mit einem Windows-Entwicklerzertifikat signiert), zeigt Windows SmartScreen möglicherweise eine Warnung: Klicke auf **Weitere Informationen** und dann auf **Trotzdem ausführen**.

### Updates

Wenn eine neue Version erscheint, meldet sich catmail. Klicke auf **Update installieren**, um sie herunterzuladen, und anschließend auf **Zum Aktualisieren neu starten**.

## Kommandozeile

Lade `catmail-<version>-<arch>-windows.zip` herunter und lege `catmail.exe` in deinem `PATH` ab.

## Passwörter

Passwörter und Anmelde-Tokens werden in der Windows-Anmeldeinformationsverwaltung gespeichert.

## Deinstallation

Deinstalliere catmail unter **Einstellungen › Apps › Installierte Apps**. Deine E-Mails, Einstellungen und Passwörter bleiben erhalten; die lokalen Dateien liegen unter `%APPDATA%\yangkx\catmail`.
