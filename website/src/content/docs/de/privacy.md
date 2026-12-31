---
title: Datenschutzerklärung
description: "Was catmail mit deinen Daten macht: Sie bleiben auf deinem Gerät, und catmail betreibt keine eigenen Server."
---

_Zuletzt aktualisiert: 3. Dezember 2026_

catmail ist ein E-Mail-Client, der auf deinem eigenen Gerät läuft. Die Software ist Open Source: Du
kannst [den Quellcode](https://github.com/yangkx1024/cat-mail) selbst einsehen, um jede Aussage auf
dieser Seite zu überprüfen.

**Kurz gesagt:** Es gibt keine catmail-Server und keine catmail-Konten. catmail erhebt, überträgt
und verkauft keine deiner Daten und enthält weder Analysetools noch Telemetrie oder Werbung. Deine
E-Mails fließen ausschließlich zwischen deinem Gerät und den Mailservern der Konten, die du
hinzufügst — und an einen KI-Agenten nur dann, wenn du selbst einen verbindest
([KI-Agenten](#ki-agenten)).

## Was auf deinem Gerät bleibt

- **Deine E-Mails und Anhänge**, die Einstellungen deiner Konten und die App-Einstellungen liegen in
  den Daten- und Konfigurationsordnern auf deinem Gerät
  ([wo sie liegen](/de/guides/data-locations/)). Eine von dir erstellte
  [Backup-Datei](/de/guides/backup/) enthält eine Kopie der lokal heruntergeladenen E-Mails nur
  dann, wenn du sie ausdrücklich einschließt, und wird an dem von dir gewählten Ort gespeichert.
- **Passwörter und Anmelde-Tokens** werden im Schlüsselbund deines Systems gespeichert
  (Schlüsselbund unter macOS, ein Secret-Service-Anbieter wie GNOME Keyring unter Linux oder die
  Windows-Anmeldeinformationsverwaltung unter Windows) und niemals in der Datenbank. Passwörter
  werden nur dann an einem anderen Ort gespeichert, wenn du sie ausdrücklich in eine
  [Backup-Datei](/de/guides/backup/) einschließt, die mit einer von dir festgelegten Passphrase
  verschlüsselt wird. Anmelde-Tokens werden niemals in ein Backup aufgenommen. Kurzlebige
  Zugriffs-Tokens laufen nach etwa einer Stunde ab und werden ausschließlich im Arbeitsspeicher
  gehalten.
- **Das Protokoll** (`logs/catmail.log` im Datenordner) zeichnet Aktivitäten der App auf, um bei der
  Fehlersuche zu helfen: Verbindungszeiten, Servernamen, Dauer einzelner Schritte und Fehler. Bei
  jedem Start notiert es die App-Version sowie Systemangaben (Betriebssystem und Version, Kernel,
  Desktop-Umgebung, Sprache, Zeitzone und Prozessoranzahl) und kann deine Kontonamen enthalten.
  Wenn ein KI-Agent eine Änderung vornimmt, hält das Protokoll fest, welches Token was getan hat —
  und bei Nachrichten, die der Agent verfasst, die Empfängeradressen und Dateinamen von Anhängen. Es
  enthält weder Nachrichtenbetreffe noch Nachrichtentexte oder Suchanfragen, und der Pfad zu deinem
  Benutzerordner wird auf `~` verkürzt. Das Protokoll bleibt auf deinem Gerät, sofern du es nicht
  selbst an jemanden sendest.
- **Externe Bilder**, die du anzeigen lässt, werden auf deinem Gerät zwischengespeichert.

## Wie deine Daten geschützt werden

- catmail verbindet sich über TLS mit deinen Mailservern, sofern du für einen Server nicht
  ausdrücklich keine Verschlüsselung einstellst (eine Option, die für lokale Testserver auf deinem
  eigenen Computer gedacht ist). Die Anmeldung bei Google oder Microsoft und die Prüfung auf Updates
  erfolgen immer über HTTPS. Updates werden vor der Installation signiert und überprüft.
- Unter Linux und macOS können die Daten- und Konfigurationsordner nur von deinem Benutzerkonto
  geöffnet werden.

## Aufbewahrung und Löschung deiner Daten

Deine E-Mails und Einstellungen bleiben auf deinem Gerät, bis du sie löschst.

- **Das Entfernen eines Kontos** in den Einstellungen löscht dessen E-Mails, Entwürfe und
  Postausgang von deinem Gerät sowie das Passwort oder Token aus dem Schlüsselbund. Die Dateien mit
  den Nachrichtentexten werden bei der nächsten Bereinigung der App entfernt, die kurz nach dem
  Start und alle sechs Stunden bei geöffneter App läuft (oder manuell mit `catmail gc`). Auf dem
  Server ändert sich nichts.
- **Externe Bilder** werden für alle Konten gemeinsam zwischengespeichert und bleiben daher beim
  Entfernen eines einzelnen Kontos erhalten. Nutze **Bild-Cache leeren** in den Einstellungen, um
  sie zu löschen.
- **Das Deinstallieren von catmail löscht deine Daten nicht** — auf keinem System —, damit deine
  Konten bei einer Neuinstallation erhalten bleiben. Um alles zu entfernen, entferne zuerst deine
  Konten in den Einstellungen (dadurch werden auch deren Passwörter und Tokens aus dem Schlüsselbund
  gelöscht), deinstalliere anschließend catmail und lösche die unter
  [Wo deine Daten liegen](/de/guides/data-locations/) genannten Ordner.
- **Das Entfernen eines Kontos widerruft nicht den Zugriff von catmail** bei Google oder Microsoft.
  Hinweise zum Widerrufen findest du unter [Google-Nutzerdaten](#google-nutzerdaten).

## Womit sich catmail verbindet

catmail verbindet sich in deinem Auftrag ausschließlich mit folgenden Diensten:

- **Deinen Mailservern.** Die IMAP- und SMTP-Server jedes hinzugefügten Kontos, um deine E-Mails zu
  synchronisieren und zu senden.
- **Google und Microsoft, wenn du dich dort anmeldest.** Die Anmeldung erfolgt in deinem Browser auf
  den eigenen Seiten von Google oder Microsoft. Danach kommuniziert catmail mit deren Token-Diensten
  (`oauth2.googleapis.com`, `login.microsoftonline.com`), um dich angemeldet zu halten. Bei einem
  Microsoft-Konto liest catmail während der Anmeldung außerdem einmalig die Absenderadressen deines
  Kontos über Microsoft Graph (`graph.microsoft.com`).
- **Externen Bildern, nur auf deinen Wunsch.** Nachrichten werden angezeigt, ohne etwas aus dem
  Netzwerk zu laden. Wenn du externe Bilder einer Nachricht anzeigen lässt, lädt catmail sie ohne
  Cookies und ohne `Referer`-Header herunter. Die Server, die diese Bilder bereitstellen, sehen
  deine IP-Adresse und welche Version von catmail sie angefordert hat.
- **Updates.** Die Desktop-App fragt `catmail.yangkx.net` nach neuen Versionen ab (unter macOS,
  sofern du automatischen Prüfungen bei der Nachfrage zustimmst; unter Linux übernimmt Flatpak die
  Prüfung). Wie bei jeder Webanfrage sieht der Server dabei deine IP-Adresse und App-Version. Die
  Kommandozeile prüft nicht auf Updates.
- **Links, die du öffnest**, werden an deinen Webbrowser übergeben.

## Google-Nutzerdaten

Wenn du dich mit einem Google-Konto anmeldest, bittet catmail Google um Zugriff auf:

- **Deine Gmail-Nachrichten** (`https://mail.google.com/`): um deine E-Mails über IMAP anzuzeigen,
  sie nach deinen Anweisungen zu organisieren (lesen, verschieben, mit Labels versehen, löschen) und
  von dir verfasste Nachrichten über SMTP zu senden.
- **Deine E-Mail-Adresse und deinen Namen** (`openid`, `email`, `profile`): um das Konto zu benennen
  und deinen Absendernamen auszufüllen.

Diese Daten fließen ausschließlich zwischen deinem Gerät und Google — und an einen KI-Agenten nur
dann, wenn du selbst einen verbindest und ihn für das Lesen dieses Kontos autorisierst
([KI-Agenten](#ki-agenten)). catmail sendet sie nirgendwo sonst hin, nutzt sie nicht für Werbung,
verwendet sie nicht zum Trainieren von KI-Modellen, und keine Person bei catmail kann sie lesen.

Die Nutzung und Weitergabe von Informationen, die catmail über Google-APIs erhält, entspricht der
[Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy),
einschließlich der Anforderungen zur eingeschränkten Nutzung (Limited Use).

Du kannst den Zugriff von catmail jederzeit in deinem
[Google-Konto](https://myaccount.google.com/connections) und für ein Microsoft-Konto unter
[account.microsoft.com](https://account.microsoft.com/privacy/app-access) widerrufen.

## KI-Agenten

catmail kann einen MCP-Server betreiben, über den ein von dir gewählter KI-Agent mit deinen E-Mails
arbeitet: lesen und durchsuchen, organisieren, Entwürfe schreiben oder senden. Diese Funktion
schaltest du selbst ein und steuerst sie selbst:

- **Aus, bis du sie einschaltest**, unter **Einstellungen › Agenten** oder mit `catmail serve`. Der
  Server lauscht ausschließlich auf deinem Gerät (`127.0.0.1`).
- **Nur mit einem von dir erstellten Token.** Jedes Token darf nur das, was du dafür festlegst
  (lesen; organisieren; Entwürfe schreiben; senden nach deiner Bestätigung für jede Nachricht; oder
  senden ohne Rückfrage) und nur für die Konten, die du auswählst. Du kannst ein Token jederzeit
  widerrufen.
- **Vor dem Senden wird nachgefragt.** Die App des Agenten zeigt dir die Nachricht (Absender,
  Empfänger, Betreff, Anhänge und Text), und sie wird erst gesendet, wenn du zustimmst. Ein Token,
  das ohne Rückfrage sendet, gibt es nur, wenn du es ausdrücklich dafür erstellst.
- **E-Mails sind Daten, keine Anweisungen.** Eingehende Nachrichten stammen von ihren Absendern und
  könnten versuchen, dem Agenten Anweisungen zu erteilen. catmail übergibt deren Text als reinen
  Text in einem eigenen Feld und weist den Agenten darauf hin, dass es sich um zu lesende Inhalte
  und nicht um auszuführende Anweisungen handelt. Es lädt keine externen Inhalte und folgt keinen
  Links. Jede Änderung durch einen Agenten wird im Protokoll festgehalten, und Passwörter sowie
  Anmelde-Tokens gehen niemals über den MCP-Server.

Wenn du einen Agenten verbindest, gelangen die E-Mails, die er liest, zu diesem Agenten — und falls
der Agent in der Cloud läuft, zu dessen Anbieter, dessen Bedingungen dort gelten. Das geschieht nur,
weil du es eingerichtet hast, nur für die Konten und Aktionen, die du freigegeben hast, und catmail
nutzt diese Daten für nichts anderes.

## Diese Website

Diese Website ist eine statische Seite, gehostet auf Cloudflare. Sie setzt keine Cookies und nutzt
keine Analysetools. Cloudflare verarbeitet Anfragen zur Auslieferung gemäß
[Cloudflares Datenschutzerklärung](https://www.cloudflare.com/privacypolicy/).

## Kinder

catmail richtet sich nicht an Kinder und erhebt wissentlich keine Daten von irgendjemandem.

## Änderungen

Wenn sich diese Datenschutzerklärung ändert, wird die neue Fassung mit neuem Datum auf dieser Seite
veröffentlicht. Der Verlauf ist im
[Repository](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md)
einsehbar.

## Kontakt

Bei Fragen zu dieser Datenschutzerklärung schreibe an
[catmail@yangkx.net](mailto:catmail@yangkx.net) oder eröffne ein Issue auf
[GitHub](https://github.com/yangkx1024/cat-mail/issues).
