---
title: Kommandozeile
description: E-Mails über das Terminal mit dem catmail-Befehl lesen, schreiben und organisieren.
sidebar:
  order: 6
---

`catmail` kann im Terminal alles, was auch die App kann: Konten hinzufügen, synchronisieren, lesen, suchen, schreiben und E-Mails organisieren. Es ist im Flatpak enthalten (`flatpak run --command=catmail net.yangkx.catmail`) und als eigener Download für jedes System verfügbar; siehe [Download](/de/download/).

Führe `catmail --help` oder `catmail <befehl> --help` aus, um alle Optionen zu sehen. Nachrichten werden über die ID aus `catmail ls` angesprochen. Wenn du mehrere Konten hast, wähle mit `-a <adresse>` das gewünschte Konto aus, falls ein Befehl danach fragt.

## Konten

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

Bei einem Passwort fragt `account add` danach oder liest es mit `--password-stdin` aus der ersten Zeile der Standardeingabe. Die Server verwenden standardmäßig TLS auf den Ports 993 und 465, sofern du nichts anderes angibst (`--imap-security`, `--smtp-security`, `--imap-port`, `--smtp-port`). Das Konto wird erst gespeichert, wenn die Server die Anmeldung akzeptieren. Nachdem du das Passwort bei deinem Anbieter geändert hast, speichert `catmail account password <konto>` das neue.

`--oauth google` oder `--oauth microsoft` öffnet deinen Browser zur Anmeldung. Falls dieser Rechner keinen Browser hat (etwa ein entfernter Server), öffne die angezeigte URL im Browser eines anderen Geräts, schließe die Anmeldung ab und füge die endgültige Weiterleitungs-URL wieder im Terminal ein. Läuft eine Anmeldung ab, meldet `catmail account reauth <konto>` dich erneut an.

`catmail identity add` fügt eine weitere Absenderadresse hinzu, und `catmail identity password <id>` setzt ein neues Passwort oder einen SMTP-API-Schlüssel dafür; `catmail identity --help` listet alle weiteren Befehle auf.

## Synchronisieren und lesen

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:alex "Quartalsbericht"
```

- `sync` ruft Ordner und Nachrichtenliste einmalig ab. `watch` hält alle Konten synchron, bis du `Strg+C` drückst.
- `ls` ohne Ordner listet alle Ordner auf. In einer Nachrichtenliste markiert `*` ungelesene, `!` markierte und `@` Nachrichten mit Anhängen. `--only` akzeptiert `unread`, `read`, `flagged` oder `unflagged` — auch in `search`.
- `read` lädt die Nachricht bei Bedarf herunter und zeigt ihren Text an. Das Lesen markiert eine Nachricht nicht als gelesen; verwende dafür `catmail mark 42 --read`. `--save` speichert Anhänge in einen Ordner.
- `search` durchsucht Betreffe, Adressen und heruntergeladene Nachrichtentexte. Jedes Wort muss vorkommen; `from:`, `to:` und `subject:` durchsuchen jeweils ein Feld. Chinesischer, japanischer und koreanischer Text unterstützt Teilwortsuche (Substring-Suche). `--server` fragt zusätzlich die Server nach Nachrichten, deren Text noch nicht heruntergeladen wurde.

## Schreiben und senden

```sh
catmail compose --to sam@example.com -s "Wochenbericht" --body-file report.txt --attach report.pdf
catmail reply 42 --all --body "Danke!"
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`, `reply` und `forward` speichern zuerst einen Entwurf, damit du ihn prüfen kannst; mit `--send` wird sofort gesendet. `--body-file -` liest den Text von der Standardeingabe.

Alles, was du sendest, läuft über den Postausgang. `catmail outbox` listet noch nicht gesendete Nachrichten auf. Bricht die Verbindung genau bei der Übergabe an den Server ab, weiß catmail nicht, ob die Nachricht angekommen ist, und sendet sie niemals selbstständig erneut: Frage beim Empfänger nach und nutze dann `catmail outbox mark-sent` oder `catmail outbox retry`.

## Organisieren

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` verschiebt Nachrichten in den Papierkorb; `--permanent` löscht sie endgültig. `label` ist für Gmail gedacht.

Änderungen erfolgen zuerst lokal auf deinem Computer und erreichen unmittelbar danach den Server. Ist der Server nicht erreichbar, warten sie in der Warteschlange: `catmail ops` zeigt sie an, und `catmail sync` oder `catmail ops flush` übermittelt sie.

## Regeln und Blockieren

```sh
catmail rules list
catmail rules preview --from newsletters@example.com --larger 5M
catmail rules add --from newsletters@example.com --archive --read --apply-to-inbox
catmail rules drafts
catmail rules apply 3
catmail block spam@example.com
catmail block @spam-domain.example
catmail blocked
```

`catmail rules` verwaltet die lokalen Regeln jedes Kontos (`list`, `add`, `edit`, `mv`, `enable`, `disable`, `rm`, `run`, `preview`) und prüft von KI-Agenten vorgeschlagene Regeln (`drafts`, `apply`, `discard`). `catmail block`, `unblock` und `blocked` verwalten die gemeinsame Sperrliste für alle Konten; siehe [Regeln und blockierte Absender](/de/guides/rules/).

## Backup und Wiederherstellung

```sh
catmail backup ~/Backups                 # schreibt dort catmail-<datum>-<zeit>.catmailbackup
catmail backup --full ~/Backups          # inklusive der lokal heruntergeladenen Nachrichten
catmail backup --passwords ~/Backups     # inklusive Passwörtern, mit abgefragter Passphrase verschlüsselt
catmail restore --check DATEI            # liest die gesamte Datei und zeigt ihren Inhalt an
catmail restore DATEI                    # ersetzt lokale Daten; --replace überspringt die Nachfrage
```

Ein Backup enthält deine Konten, Regeln, Entwürfe, den Postausgang und deine Einstellungen; Nachrichten nur mit `--full` und Passwörter nur mit `--passwords` (beim Wiederherstellen wird dann nach der Passphrase gefragt; `--passphrase-stdin` liest sie von der Standardeingabe); siehe [Backup und Wiederherstellung](/de/guides/backup/). Nach der Wiederherstellung auf einem anderen Computer zeigt `catmail sync`, welche Konten `catmail account password` oder `catmail account reauth` benötigen.

## Skripte

Mit `--json` liefert jeder Befehl eine maschinenlesbare Ausgabe. Der Exit-Code gibt das Ergebnis an:

| Status | Bedeutung |
|---|---|
| `0` | Erledigt |
| `1` | Fehlgeschlagen |
| `2` | Falsche Verwendung |
| `3` | Lokal vorgemerkt; führe `catmail sync`, `ops flush` oder `outbox flush` zum Abschließen aus |
| `4` | Zustellung einer Nachricht unklar: siehe `catmail outbox` |

## Während die App geöffnet ist

Es kann immer nur ein `catmail`-Prozess gleichzeitig auf deine Maildaten zugreifen. Während die App läuft (auch im Hintergrund), kann die Kommandozeile denselben Datenordner nicht öffnen und meldet einen Fehler. Beende die App zuerst oder lasse deine Skripte und KI-Agenten über [MCP](/de/guides/ai-agents/) mit ihr kommunizieren. Auf einem Rechner ohne Desktop-App hält `catmail watch` deine E-Mails synchron, oder `catmail serve` synchronisiert und stellt gleichzeitig MCP bereit.

Mit `--data-dir` und `--config-dir` (oder `CATMAIL_DATA_DIR` und `CATMAIL_CONFIG_DIR`) nutzt die Kommandozeile andere Ordner; siehe [Wo deine Daten liegen](/de/guides/data-locations/).
