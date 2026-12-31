---
title: Erste Schritte
description: Dein erstes E-Mail-Konto hinzufügen und dich in catmail zurechtfinden.
sidebar:
  order: 1
---

## Konto hinzufügen

Wenn du catmail zum ersten Mal öffnest, wähle aus, wie du dich anmelden möchtest:

- **Mit Google anmelden** oder **Mit Microsoft anmelden** öffnet deinen Browser für eine sichere Anmeldung — catmail sieht dein Passwort nie.
- **Mit Passwort anmelden** verbindet jedes beliebige E-Mail-Konto über Adresse, Passwort und Mailserver (Posteingangsserver IMAP und Postausgangsserver SMTP). Für Gmail, iCloud, QQ Mail und NetEase Mail verwende ein App-Passwort bzw. einen Autorisierungscode (siehe unten).

catmail speichert das Konto erst, nachdem geprüft wurde, dass sowohl Empfangen als auch Senden funktionieren. Sollte eine Anmeldung später ablaufen, erscheint unten in der Seitenleiste **Erneut anmelden**. Akzeptiert der Server ein Passwort nicht mehr, erscheint **Passwort eingeben**.

:::note
Die Anmeldung mit Google ist auf Testnutzer beschränkt, solange Google catmail überprüft. Bis dahin kannst du Gmail sofort mit einem App-Passwort (siehe unten) verbinden. Manche Microsoft-365-Arbeitskonten benötigen eine Freigabe durch den Administrator, bis Microsoft die Herausgeberverifizierung (Überprüfung der Entwickleridentität) abgeschlossen hat.
:::

## App-Passwörter für gängige Anbieter

Viele Anbieter akzeptieren in E-Mail-Apps von Drittanbietern nicht dein reguläres Kontopasswort. Aktiviere stattdessen den IMAP-Zugriff (damit E-Mail-Apps deine Nachrichten synchronisieren können) und erstelle ein App-Passwort (oder einen Autorisierungscode) für das Passwortfeld in catmail.

### Gmail

1. Aktiviere die [Bestätigung in zwei Schritten bei Google](https://myaccount.google.com/signinoptions/two-step-verification), falls sie noch nicht aktiv ist.
2. Öffne die [Google-App-Passwörter](https://myaccount.google.com/apppasswords), gib einen Namen wie `catmail` ein und klicke auf **Erstellen**.
3. Kopiere das 16-stellige Passwort (Leerzeichen spielen keine Rolle) und füge es in catmail unter **Mit Passwort anmelden** ein:
   - Posteingang (IMAP): `imap.gmail.com`, Port `993`, TLS (verschlüsselt)
   - Postausgang (SMTP): `smtp.gmail.com`, Port `465`, TLS (oder Port `587`, STARTTLS)

Weitere Infos: [Google-Hilfe — Mit App-Passwörtern anmelden](https://support.google.com/accounts/answer/185833).

### iCloud Mail

1. Stelle sicher, dass die Zwei-Faktor-Authentifizierung für deinen Apple Account aktiviert ist.
2. Öffne [account.apple.com](https://account.apple.com/), gehe zu **Anmeldung und Sicherheit › App-spezifische Passwörter** und erstelle ein Passwort mit dem Namen `catmail`.
3. Kopiere das erzeugte Passwort und füge es in catmail unter **Mit Passwort anmelden** zusammen mit deiner `@icloud.com`-Adresse (oder `@me.com` / `@mac.com`) ein:
   - Posteingang (IMAP): `imap.mail.me.com`, Port `993`, TLS
   - Postausgang (SMTP): `smtp.mail.me.com`, Port `587`, STARTTLS

Weitere Infos: [Apple Support — Mit app-spezifischen Passwörtern anmelden](https://support.apple.com/102654).

### QQ Mail

1. Melde dich im Browser bei [QQ Mail](https://mail.qq.com/) an, öffne **Einstellungen › Konto** (**设置 › 账户**) und scrolle zu **POP3/IMAP/SMTP**.
2. Aktiviere **IMAP/SMTP**, schließe die Sicherheitsprüfung ab und kopiere den 16-stelligen Autorisierungscode (**授权码**).
3. Füge diesen Code in catmail unter **Mit Passwort anmelden** als Passwort ein:
   - Posteingang (IMAP): `imap.qq.com`, Port `993`, TLS
   - Postausgang (SMTP): `smtp.qq.com`, Port `465`, TLS (oder Port `587`, STARTTLS)

Weitere Infos: [QQ Mail Hilfe-Center](https://service.mail.qq.com/).

### NetEase Mail (163 / 126 / yeah.net)

1. Melde dich im Browser bei [163 Mail](https://mail.163.com/) oder [126 Mail](https://mail.126.com/) an und öffne **Einstellungen › POP3/SMTP/IMAP** (**设置 › POP3/SMTP/IMAP**).
2. Aktiviere **IMAP/SMTP**, schließe die Verifizierung ab und kopiere das 16-stellige Autorisierungspasswort (**授权密码**).
3. Füge diesen Code in catmail unter **Mit Passwort anmelden** als Passwort ein (ersetze `163.com` bei Bedarf durch `126.com` oder `yeah.net`):
   - Posteingang (IMAP): `imap.163.com`, Port `993`, TLS
   - Postausgang (SMTP): `smtp.163.com`, Port `465`, TLS

Weitere Infos: [NetEase Mail Hilfe-Center](https://help.mail.163.com/).

## Zurechtfinden in catmail

- **Gemeinsame Ordner**: Unter **Einstellungen › Konten** kannst du beliebig viele E-Mail-Konten hinzufügen. Sobald du mehr als ein Konto hast, fasst **Gemeinsame Ordner** oben in der Seitenleiste **Posteingang**, **Entwürfe**, **Gesendet**, **Archiv**, **Markiert**, **Spam** und **Papierkorb** über alle Konten zusammen — mit zusammengeführten eigenen Ordnern und Gmail-Labels unter **Ordner** und **Labels**. Fahre mit der Maus über einen zusammengeführten Ordner oder ein Label, um zu sehen, zu welchen Konten es gehört. Gmails **Alle Nachrichten** und **Wichtig** bleiben in ihrem jeweiligen Konto.
- **Konversationen und Lesen**: Zusammengehörige Nachrichten werden standardmäßig zu Konversationen gruppiert. Jede Konversation erscheint als eine Zeile mit ihrer Nachrichtenanzahl; im Lesebereich erscheinen zugehörige Nachrichten in den Abschnitten **Ältere Nachrichten** und **Neuere Nachrichten** (inklusive deiner Antworten aus „Gesendet“), während angehängte Zitate hinter **Zitierten Text anzeigen** eingeklappt werden. Unter **Einstellungen › Lesen** kannst du die Konversationsgruppierung ausschalten oder **Lesebereich immer anzeigen** aktivieren. Das Hauptfenster merkt sich Position, Größe sowie die Breiten von Seitenleiste und Nachrichtenliste.
- **E-Mails organisieren**: Ziehe Nachrichten aus der Liste auf einen Ordner oder ein Gmail-Label in der Seitenleiste, um sie zu verschieben oder mit einem Label zu versehen (ziehst du eine ausgewählte Nachricht, werden alle ausgewählten Nachrichten zusammen verschoben). Markiere mehrere Nachrichten mit `Strg+A`, `Strg+Klick` und `Umschalt+Klick` (`Cmd` auf dem Mac) und klicke mit der rechten Maustaste auf **Spam** oder **Papierkorb** in der Seitenleiste für **Spam leeren** oder **Papierkorb leeren**.
- **Schreiben und Entwürfe**: Beim Tippen in **An**, **Cc** oder **Bcc** schlägt der Editor Adressen aus deinen E-Mails vor (Empfänger, denen du bereits geschrieben hast, zuerst) und lässt dich wiederverwendbare **Vorlagen** einfügen. **Entwürfe** listet auch Entwürfe auf, die in anderen Mail-Apps erstellt wurden — du kannst sie lesen, über **Bearbeiten** weiterführen, verschieben oder löschen.

## Einstellungen

Konten, Absenderadressen, Leseeinstellungen, Regeln, Vorlagen, Designs und der Zugriff für KI-Agenten befinden sich alle in den **Einstellungen** (`Strg+,` bzw. `Cmd+,` und **Einstellungen…** im App-Menü auf dem Mac).

## Hintergrundsynchronisierung

Schließt du das Fenster, läuft catmail leise im Hintergrund weiter, hält deine E-Mails aktuell und zeigt die Anzahl ungelesener Nachrichten im Infobereich sowie in Taskleiste oder Dock an (macOS-Dock, Windows-Taskleiste und unterstützte Linux-Docks). Du kannst es außerdem automatisch bei der Anmeldung starten lassen.
