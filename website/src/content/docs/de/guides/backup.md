---
title: Backup und Wiederherstellung
description: Sichere deine Konten, Regeln, Entwürfe und Einstellungen in einer Datei und stelle sie auf diesem oder einem anderen Computer wieder her.
sidebar:
  order: 8
---

Ein Backup ist eine einzelne Datei (`.catmailbackup`) mit allem, was kein Mailserver für dich aufbewahrt:

- deine Konten und ihre Absenderadressen;
- Regeln und blockierte Absender;
- Entwürfe und der Postausgang samt Anhängen;
- Einstellungen (einschließlich Vorlagen), importierte Designs und MCP-Tokens.

Standardmäßig enthält ein Backup **keine E-Mails**. Deine Nachrichten bleiben auf deinen Mailservern und kehren beim Synchronisieren zurück — es sei denn, du wählst [Heruntergeladene Nachrichten einschließen](#heruntergeladene-nachrichten-einschließen).

Ein Backup enthält außerdem **keine Passwörter**, sofern du nicht [Passwörter einschließen](#passwörter-einschließen) wählst. Anmelde-Tokens von Google und Microsoft werden niemals eingeschlossen; sie bleiben in deinem System-Schlüsselbund.

Backups ohne Passwörter sind unverschlüsselt. Jeder, der die Datei öffnet, kann deine Entwürfe und Adressen (sowie deine E-Mails, falls eingeschlossen) lesen — bewahre sie daher an einem sicheren Ort auf.

## Backup erstellen

- In der App: **Einstellungen › Allgemein › Backup erstellen**, dann den Speicherort für die Datei wählen.
- Auf der Kommandozeile: `catmail backup ~/Backups` schreibt `catmail-<datum>-<zeit>.catmailbackup` in diesen Ordner; gib stattdessen einen Dateinamen an, um ihn selbst festzulegen. Eine bestehende Datei wird niemals überschrieben.

### Heruntergeladene Nachrichten einschließen

Ein Backup kann die lokal auf diesen Computer heruntergeladenen Nachrichten mitnehmen, sodass nach dem Wiederherstellen nichts erneut geladen werden muss und die Suche sofort funktioniert. Die Datei ist dann etwa so groß wie der Datenordner von catmail und braucht beim Schreiben eine Weile: catmail zeigt den Fortschritt an, und **Abbrechen** (`Strg+C` auf der Kommandozeile) bricht ab, ohne eine Datei zu schreiben.

- In der App: Wähle **Backup erstellen** und aktiviere im Dialog **Heruntergeladene Nachrichten einschließen**.
- Auf der Kommandozeile: `catmail backup --full DATEI`.

Dies ist eine Kopie der lokal heruntergeladenen Nachrichten, kein vollständiges Archiv deiner Postfächer: Nachrichten, die catmail nicht heruntergeladen hatte, sind nicht enthalten, und die Server bleiben der Speicherort deiner E-Mails.

### Passwörter einschließen

App-Passwörter werden oft nur einmal angezeigt, daher kann ein Backup die Passwörter deiner Konten mitnehmen. Die gesamte Datei wird dann mit einer von dir gewählten Passphrase verschlüsselt:

- In der App: Wähle **Backup erstellen**, aktiviere im Dialog **Passwörter einschließen** und gib die Passphrase zweimal ein.
- Auf der Kommandozeile: `catmail backup --passwords DATEI` fragt zweimal nach der Passphrase (`--passphrase-stdin` liest sie stattdessen von der Standardeingabe).

Zum Wiederherstellen brauchst du dieselbe Passphrase, und **eine vergessene Passphrase kann nicht wiederhergestellt werden**. Anmeldungen bei Google oder Microsoft sind nie im Backup enthalten: Nach dem Wiederherstellen meldest du dich erneut an. Verschlüsselte Backups nutzen das [age](https://age-encryption.org)-Verschlüsselungsformat und lassen sich auch mit dem `age`-Werkzeug öffnen.

## Wiederherstellen

Das Wiederherstellen ersetzt alles, was catmail auf diesem Computer gespeichert hat: die Konten mit ihren Regeln und Entwürfen, den Postausgang, die Einstellungen und die lokal gespeicherten E-Mails.

- In der App: **Einstellungen › Allgemein › Wiederherstellen** oder **Aus Backup wiederherstellen** auf der Anmeldeseite einer neuen Installation. catmail zeigt Datum und Konten des Backups an, fragt nach und startet anschließend neu.
- Auf der Kommandozeile: `catmail restore DATEI`. Vor dem Ersetzen vorhandener Konten fragt der Befehl nach (`--replace` überspringt die Nachfrage). `catmail restore --check DATEI` liest die gesamte Datei und zeigt an, was darin enthalten ist, ohne etwas zu verändern.
- Ein verschlüsseltes Backup fragt zuerst nach seiner Passphrase (auf der Kommandozeile liest `--passphrase-stdin` sie von der Standardeingabe).
- Ein Backup mit E-Mails braucht beim Lesen eine Weile: catmail zeigt den Fortschritt an, und ein Abbruch lässt alles unverändert.

Wenn die App ihre Daten nicht mehr öffnen kann (beschädigt oder von einer neueren catmail-Version erstellt), erklärt das Fenster den Grund und bietet direkt dort **Aus Backup wiederherstellen** an; auch `catmail restore` funktioniert in diesem Fall.

Können die Einstellungen des Backups nicht zurückgeschrieben werden, weist catmail vor dem Neustart darauf hin: Konten, Regeln und Entwürfe werden dennoch wiederhergestellt, und ein späteres erneutes Wiederherstellen holt die Einstellungen nach.

## Nach dem Wiederherstellen

- Die E-Mails werden beim Synchronisieren der Konten wieder heruntergeladen. Wenn das Backup heruntergeladene Nachrichten enthielt, sind diese sofort da, und nur seitdem eingegangene Nachrichten werden nachgeladen.
- Passwörter aus dem Backup werden in den Schlüsselbund dieses Computers übernommen: Diese Konten brauchen keine weiteren Schritte.
- Ohne Passwörter im Backup hat der Schlüsselbund auf demselben Computer meist noch deine Passwörter, sodass nichts weiter nötig ist. Gespeicherte Passwörter sind an die Serveradresse gebunden, für die sie angelegt wurden: Hat sich die Serveradresse geändert oder konnte catmail seine vorherigen Daten nicht zum Abgleich lesen, wirst du erneut nach dem Passwort gefragt. Auf einem anderen Computer fragt jedes Konto einmalig nach: **Passwort eingeben** in der Seitenleiste (oder `catmail account password`) bzw. **Erneut anmelden** für Konten mit Google- oder Microsoft-Anmeldung.
- Nachrichten, die noch im Postausgang warteten, werden nicht automatisch gesendet: Der Computer, auf dem das Backup erstellt wurde, hat sie inzwischen vielleicht schon gesendet. Sie bleiben im Postausgang, damit du sie erneut senden oder abbrechen kannst.
- Ein Backup einer neueren catmail-Version kann von einer älteren Version nicht wiederhergestellt werden: Aktualisiere catmail zuerst.
