---
title: Häufige Fragen
description: Antworten auf häufige Fragen zu catmail.
sidebar:
  order: 10
---

## Basiert catmail auf Electron?

Nein. catmail ist in Rust geschrieben und nutzt das native UI-Toolkit jedes Systems (GTK 4 unter Linux, AppKit unter macOS und Win32 unter Windows). Nachrichtentexte werden im System-WebView (`WebKitGTK`, `WKWebView` oder `WebView2`) dargestellt, ohne Chromium mitzuliefern.

## Welche E-Mail-Anbieter unterstützt catmail?

catmail funktioniert mit jedem Standard-IMAP- und SMTP-Server. Google (Gmail und Google Workspace) sowie Microsoft (Outlook.com und Microsoft 365) unterstützen die browserbasierte OAuth-2.0-Anmeldung, Gmail-Labels bleiben nativ erhalten, und Anbieter wie iCloud Mail, QQ Mail und NetEase Mail verbinden sich mit einem App-Passwort; siehe [Erste Schritte](/de/guides/getting-started/).

## Kann ich catmail mit KI-Agenten wie Claude Code, Codex oder Cursor nutzen?

Ja. catmail bringt einen eingebauten lokalen Model-Context-Protocol-Server (MCP) mit, der nur auf `127.0.0.1` lauscht und standardmäßig ausgeschaltet ist. Damit kannst du jedes deiner klassischen IMAP/SMTP-, Gmail- oder Outlook-Konten mit KI-Agenten verbinden, ohne den Anbieter zu wechseln oder Zugangsdaten in eine Cloud hochzuladen. Jeder Agent bekommt ein eigenes Token für ausgewählte Konten und eine von fünf Berechtigungsstufen — von nur lesen bis senden, standardmäßig mit Bestätigung vor dem Versand; siehe [KI-Agenten (MCP)](/de/guides/ai-agents/).

## Funktioniert catmail offline und unterstützt CJK-Volltextsuche?

Ja. Alle synchronisierten E-Mails werden lokal in SQLite gespeichert, sodass du auch ohne Internetverbindung lesen, suchen und organisieren kannst — inklusive Volltextsuche in Deutsch, Englisch, Chinesisch, Japanisch und Koreanisch. Offline vorgenommene Änderungen werden lokal vorgemerkt und synchronisiert, sobald du wieder verbunden bist.

## Unterstützt catmail Konversationsansicht, gemeinsame Ordner und ein Drei-Spalten-Layout?

Ja. Zusammengehörige Nachrichten werden standardmäßig als Konversation gruppiert (lässt sich unter **Einstellungen › Lesen** ausschalten), ältere und neuere Nachrichten erscheinen im Lesebereich, und angehängte Zitate werden automatisch eingeklappt. Sobald du mehrere Konten hinzufügst, fasst **Gemeinsame Ordner** oben in der Seitenleiste ihre Ordner und Labels zusammen. Der Lesebereich ist standardmäßig ausblendbar; unter **Einstellungen › Lesen** kannst du **Lesebereich immer anzeigen** für ein dauerhaftes Drei-Spalten-Layout aktivieren. Das Fenster merkt sich Größe, Position und Spaltenbreiten.

## Enthält catmail einen Kalender, Kontakte oder PGP-Verschlüsselung?

Nein. catmail konzentriert sich auf schnelle, lokale E-Mails mit Desktop-App, [Kommandozeile](/de/guides/command-line/) und lokaler [MCP-Unterstützung](/de/guides/ai-agents/). Es bringt keinen Kalender, RSS-Reader und keine PGP-/S/MIME-Verschlüsselung mit.

## Laufen meine E-Mails über einen catmail-Server?

Nein. catmail betreibt keinen eigenen Server: Es spricht direkt mit deinem E-Mail-Anbieter und speichert deine E-Mails, Einstellungen und Protokolle [auf deinem Gerät](/de/guides/data-locations/). Die [Datenschutzerklärung](/de/privacy/) listet alles auf, womit es sich verbindet.

## „Mit Google anmelden“ funktioniert bei mir nicht

Solange Google catmail überprüft, funktioniert die Anmeldung mit Google nur für Testnutzer. Bis dahin kannst du Gmail mit einem App-Passwort hinzufügen: siehe [Erste Schritte](/de/guides/getting-started/#gmail).

## Meine Gmail-Labels werden als Ordner angezeigt

catmail zeigt Gmail-Labels unter **Labels** an, wenn Gmail „Alle Nachrichten“ über IMAP freigibt. Ist das nicht der Fall, weist die Seitenleiste darauf hin und Labels erscheinen als Ordner. Aktiviere in den Gmail-Einstellungen unter **Labels** für „Alle Nachrichten“ die Option **In IMAP anzeigen**.

## Die Bilder einer Nachricht werden nicht angezeigt

catmail lädt beim Öffnen einer Nachricht nichts aus dem Internet: Externe Bilder können dem Absender verraten, wann und wo du die Nachricht gelesen hast. Um sie zu sehen, wähle in der Nachricht **Externe Bilder anzeigen**.

## Das Fenster ist geschlossen, aber catmail läuft weiter

Das liegt an der standardmäßig aktiven Option **Nach dem Schließen des Fensters weiterlaufen**: catmail bleibt im Infobereich bzw. in der Menüleiste, um deine E-Mails synchron zu halten und dich über neue Nachrichten zu informieren. Beende es über das Tray-Menü oder mit `Strg+Q` (`Cmd+Q` auf dem Mac), oder schalte die Option unter **Einstellungen › Allgemein** aus.

## Die Kommandozeile meldet, dass eine andere catmail-Instanz den Ordner bereits verwendet

Es kann immer nur eine catmail-Instanz gleichzeitig deinen Mail-Ordner öffnen. Die App läuft bereits, möglicherweise im Hintergrund. Beende sie zuerst oder lasse deine Skripte über [MCP](/de/guides/ai-agents/) mit der laufenden App arbeiten. `catmail mcp token` funktioniert in jedem Fall.

## Bei einer Nachricht im Postausgang steht „Zustellung nicht bestätigt“

Die Verbindung ist abgebrochen, nachdem die Nachricht deinen Mailserver erreicht hat, aber bevor der Server den Empfang bestätigt hat — sie ist also möglicherweise angekommen. catmail sendet sie niemals selbstständig erneut, damit niemand sie doppelt erhält. Frage beim Empfänger nach und wähle dann **Als gesendet markieren** oder **Erneut senden**, falls sie nicht angekommen ist.

## catmail kann mein Passwort unter Linux nicht speichern

catmail speichert Passwörter über das Linux-Secret-Service-Protokoll im Schlüsselbund deines Desktops. Die meisten Desktops bringen diesen bereits mit. Auf einem minimalen System installiere GNOME Keyring oder KeePassXC (mit aktivierter Secret-Service-Integration).

## Windows warnt mich vor dem Installer

Der Installer ist noch nicht codesigniert, daher warnt SmartScreen möglicherweise: Klicke auf **Weitere Informationen** und dann auf **Trotzdem ausführen**. Siehe [Installation unter Windows](/de/install/windows/).

## Wo melde ich ein Problem?

Eröffne ein Issue auf [GitHub](https://github.com/yangkx1024/cat-mail/issues). Das Protokoll `logs/catmail.log` im [Datenordner](/de/guides/data-locations/) hilft dabei. Es enthält keine deiner Nachrichten, kann aber deine E-Mail-Adressen enthalten — schau es dir vor dem Anhängen also kurz an.
