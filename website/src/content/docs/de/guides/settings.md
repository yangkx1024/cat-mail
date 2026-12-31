---
title: Einstellungen
description: Was die einzelnen Bereiche der catmail-Einstellungen bewirken.
sidebar:
  order: 2
---

Öffne die Einstellungen mit `Strg+,` (`Cmd+,` oder **Einstellungen…** im App-Menü auf dem Mac) oder über das Zahnrad unten in der Seitenleiste. Jede Änderung wirkt sofort in allen geöffneten Fenstern.

## Allgemein

- **Sprache**: die Systemsprache oder Englisch, Deutsch, Vereinfachtes Chinesisch, Traditionelles Chinesisch oder Japanisch.
- **Bei Anmeldung öffnen**: catmail startet automatisch, wenn du dich anmeldest. Wenn es nach dem Schließen des Fensters weiterläuft, startet es im Hintergrund, ohne ein Fenster zu öffnen.
- **Nach dem Schließen des Fensters weiterlaufen** (standardmäßig aktiv): catmail bleibt im Infobereich bzw. in der Menüleiste, synchronisiert deine E-Mails und versendet Nachrichten im Postausgang. Beende es über das Tray-Menü oder mit `Strg+Q`. Ist diese Option aus, beendet das Schließen des letzten Fensters catmail.
- **Über neue Nachrichten benachrichtigen** (standardmäßig aktiv).
- **Backup**: **Backup erstellen** sichert deine Konten, Regeln, Entwürfe, Vorlagen und Einstellungen in eine Datei, und **Wiederherstellen** stellt deine Daten aus einer Backup-Datei wieder her; siehe [Backup und Wiederherstellung](/de/guides/backup/). **Backup erstellen** fragt, ob heruntergeladene Nachrichten und Passwörter eingeschlossen werden sollen. Wenn du Passwörter einschließt, wird das Backup mit einer von dir eingegebenen Passphrase verschlüsselt.

## Darstellung

Wähle **System**, **Hell** oder **Dunkel** sowie jeweils ein Design dafür. Siehe [Designs](/de/guides/themes/).

**Textgröße** verkleinert oder vergrößert die Schrift der App; **Standard** folgt der Textgröße deines Systems. `Strg++`, `Strg+-` und `Strg+0` ändern sie aus jedem Fenster heraus. Nachrichten behalten die Schriftgrößen, mit denen sie verfasst wurden.

## Konten

- **Konto hinzufügen** öffnet dieselbe Anmeldung wie beim ersten Start von catmail.
- **Konto entfernen** löscht die E-Mails, Entwürfe und den Postausgang dieses Kontos von diesem Computer und entfernt das Passwort oder die Anmeldung aus dem Schlüsselbund deines Systems (Schlüsselbund unter macOS, Anmeldeinformationsverwaltung unter Windows oder Keyring unter Linux). Auf dem Server ändert sich nichts.
- **Passwort ändern** (das Schlüsselsymbol) nimmt ein neues Passwort für ein Konto mit Passwortanmeldung oder für eine Absenderadresse mit eigenem Login entgegen, nachdem du es bei deinem Anbieter geändert hast. Es wird gespeichert, sobald der Server es akzeptiert.
- **Absenderadresse hinzufügen** erlaubt einem Konto, über den eigenen SMTP-Server einer weiteren Adresse unter dieser Adresse zu senden. **Als Standard festlegen** wählt die Adresse für neue Nachrichten. Wenn du eine Adresse entfernst, werden Entwürfe davon stattdessen über deine Standardadresse gesendet.
- **Server speichert in Gesendet**: Aktiviere dies für eine Absenderadresse, deren Server gesendete Nachrichten bereits selbst in „Gesendet“ ablegt (wie Gmail), damit catmail keine zweite Kopie speichert.

## Lesen

- **Lesebereich immer anzeigen** (standardmäßig aus): hält das Drei-Spalten-Layout sichtbar, auch wenn keine Nachricht ausgewählt ist. Ist die Option aus, öffnet sich der Lesebereich bei Auswahl einer Nachricht und schließt sich, wenn die Auswahl aufgehoben wird.
- **Nachrichten nach Konversation gruppieren** (standardmäßig aktiv): fasst Nachrichten eines Gesprächsverlaufs in einer Zeile mit ihrer Anzahl zusammen und wendet Aktionen auf dieser Zeile auf alle zugehörigen Nachrichten im Ordner an. Im Lesebereich erscheinen ältere und neuere Nachrichten der Konversation neben der geöffneten Nachricht.
- **Nachrichten beim Öffnen als gelesen markieren** (standardmäßig aktiv).
- **Externe Bilder**: Nachrichten öffnen sich, ohne etwas aus dem Internet zu laden. Um die Bilder einer Nachricht zu sehen, wähle darin **Externe Bilder anzeigen**. Bilder, die du anzeigen lässt, werden auf diesem Computer gespeichert und beim nächsten Mal sofort angezeigt, ohne erneut geladen zu werden. **Bild-Cache leeren** löscht sie.

## Regeln

Eingehende E-Mails automatisch sortieren, von KI-Agenten vorgeschlagene Regeln prüfen und blockierte Absender verwalten. Siehe [Regeln und blockierte Absender](/de/guides/rules/).

## Vorlagen

Erstelle, bearbeite und lösche wiederverwendbare Nachrichtenvorlagen und Schnellantworten mit Name, Standardbetreff und Nachrichtentext. Sobald du mindestens eine Vorlage hast, erscheint beim Verfassen ein Menü **Vorlagen**, um den Text an der Cursorposition einzufügen; der Betreff der Vorlage füllt die Betreffzeile nur, wenn sie leer ist, sodass Antworten ihren Betreff behalten. Vorlagen werden zusammen mit deinen Einstellungen gespeichert und in Backups eingeschlossen.

## Agenten

Ermöglicht KI-Agenten den Zugriff auf deine E-Mails über MCP. Siehe [KI-Agenten (MCP)](/de/guides/ai-agents/).

## Über

Zeigt die installierte Version, den Build-Commit und Links zum Projekt.
