---
title: Wo deine Daten liegen
description: Die Ordner, in denen catmail deine E-Mails, Einstellungen und Protokolle speichert.
sidebar:
  order: 9
---

catmail speichert alles auf deinem Gerät, verteilt auf zwei Ordner:

- **Daten**: deine E-Mails, Anhänge und das Protokoll (`logs/catmail.log`).
- **Konfiguration**: Einstellungen und die MCP-Tokens.

| System | Daten | Konfiguration |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux (Flatpak) | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

Die Kommandozeile kann andere Ordner verwenden: über `--data-dir` und `--config-dir` oder die Umgebungsvariablen `CATMAIL_DATA_DIR` und `CATMAIL_CONFIG_DIR`.

Passwörter und Anmelde-Tokens liegen nicht in diesen Ordnern, sondern im Schlüsselbund deines Systems.

Um catmail auf einen anderen Computer umzuziehen oder eine Sicherung deiner Konten, Regeln und Entwürfe aufzubewahren, kopiere diese Ordner nicht direkt, sondern nutze [Backup und Wiederherstellung](/de/guides/backup/).

Es kann immer nur eine catmail-Instanz gleichzeitig auf einen Datenordner zugreifen. Während die App läuft — auch im Hintergrund —, kann die Kommandozeile denselben Ordner nicht öffnen, außer für `catmail mcp token`.
