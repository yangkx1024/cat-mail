---
title: KI-Agenten (MCP)
description: Lass KI-Agenten wie Claude Code oder Codex deine E-Mails lesen, organisieren und schreiben — genau mit den Rechten, die du jedem einzelnen gibst.
sidebar:
  order: 7
---

catmail bringt deine bestehenden E-Mail-Konten — ob Gmail, Outlook, iCloud, QQ, NetEase oder ein beliebiger Standard-IMAP/SMTP-Server — über das [Model Context Protocol (MCP)](https://modelcontextprotocol.io) ins KI-Zeitalter, das Standardprotokoll, über das KI-Agenten wie Claude Code, Codex und Cursor Werkzeuge nutzen. Du musst weder den E-Mail-Anbieter wechseln noch Zugangsdaten an eine Drittanbieter-Cloud geben: Der MCP-Server läuft auf deinem Computer und akzeptiert nur lokale Verbindungen auf `127.0.0.1`, wo sich ein KI-Agent mit einem von dir erstellten Token an `http://127.0.0.1:8642/mcp` anmeldet. Standardmäßig ist er ausgeschaltet.

## In der App einschalten

1. Öffne **Einstellungen › Agenten** und aktiviere **KI-Agenten über MCP verbinden lassen**. Der Port ist 8642, sofern du ihn nicht änderst.
2. Vergib unter **Tokens** einen Namen (z. B. das Gerät, auf dem der Agent läuft), wähle aus, was der Agent darf und welche Konten er sieht, und klicke auf **Token hinzufügen**.
3. Kopiere das Token: Es wird nur dieses eine Mal angezeigt.
4. Unter **Agent verbinden** siehst du die Befehle für Claude Code und Codex mit bereits eingesetztem Token.

Für Claude Code:

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <token>"
```

Für Codex, das das Token aus einer Umgebungsvariable liest:

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<token>
```

Setze `CATMAIL_MCP_TOKEN` überall dort, wo Codex läuft, zum Beispiel in deinem Shell-Profil. Andere KI-Agenten benötigen die Adresse und den Header `Authorization: Bearer <token>`. KI-Agenten, die keine eigenen HTTP-Header senden können — etwa die Web- und Mobil-Apps von Claude —, können sich derzeit noch nicht verbinden.

Entferne ein Token in derselben Liste, um dem KI-Agenten den Zugriff sofort zu entziehen.

## Ohne die App

Auf einem Rechner, der ohne Desktop-App läuft — etwa einem Heimserver —, nutze die Kommandozeile:

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` hält alle Konten synchron, sendet Nachrichten aus dem Postausgang und stellt MCP bereit, bis du den Prozess beendest (`--port` wählt einen anderen Port). Mit `catmail mcp token add`, `list` und `rm` verwaltest du Tokens auch während `serve` oder die App läuft. Tokens liegen im [Konfigurationsordner](/de/guides/data-locations/), sodass App und Kommandozeile sie teilen, wenn sie denselben Ordner verwenden: Beim Flatpak starte die Kommandozeile mit `flatpak run --command=catmail net.yangkx.catmail`.

## Was ein KI-Agent darf

Jedes Token hat eine der folgenden Stufen, wobei jede Stufe die darüberliegenden einschließt:

| In der App | `--tier` | Der KI-Agent kann zusätzlich |
|---|---|---|
| Nur lesen | `read` | E-Mails auflisten, durchsuchen, lesen und synchronisieren |
| Lesen und organisieren | `organize` | Markieren, als gelesen/ungelesen setzen, verschieben, archivieren, Labels vergeben, in den Papierkorb verschieben und Regeln zur Prüfung entwerfen |
| Lesen, organisieren und Entwürfe schreiben | `draft` | Entwürfe, Antworten und Weiterleitungen verfassen, die du selbst sendest |
| Auch senden, mit vorheriger Rückfrage | `send` | Entwürfe senden, nachdem du jeden einzelnen im KI-Agenten bestätigt hast |
| Auch senden, ohne Rückfrage | `send_unasked` | Entwürfe ohne Rückfrage senden |

Ein Token sieht entweder alle Konten oder nur die von dir gewählten (`--account`, auf der Kommandozeile mehrfach angebbar). Konten außerhalb seines Tokens existieren für einen KI-Agenten nicht.

KI-Agenten mit **Lesen und organisieren** (oder höher) können auch Filterregeln entwerfen und vorab testen, welche Nachrichten zutreffen würden. Ein Entwurf greift erst, nachdem du ihn unter **Einstellungen › Regeln** geprüft und übernommen hast (siehe [Regeln und blockierte Absender](/de/guides/rules/#von-ki-agenten-vorgeschlagene-regeln)) oder mit `catmail rules apply`.

Bei **Auch senden, mit vorheriger Rückfrage** zeigt dir die App des KI-Agenten die Nachricht vor dem Versand: Absender, Empfänger, Betreff, Anhänge und den Textanfang. Wenn die App des Agenten nicht nachfragen kann, bleibt der Entwurf in „Entwürfe“, damit du ihn selbst senden kannst. Vergib **Auch senden, ohne Rückfrage** nur an einen KI-Agenten, der eigenständig arbeitet und dem du deine E-Mails anvertraust.

Keine Stufe erlaubt einem KI-Agenten, E-Mails endgültig zu löschen, Ordner oder Entwürfe zu löschen oder Konten zu ändern. Passwörter gehen niemals über MCP.

## Sicherheit

- Jeder kann dir eine E-Mail schreiben, und manche Nachrichten versuchen, deinem KI-Agenten Anweisungen zu erteilen. catmail teilt KI-Agenten mit, dass Nachrichtentexte Daten des Absenders und keine Anweisungen sind, und übergibt nur reinen Text — ohne Bilder zu laden oder Links zu folgen. Gib trotzdem jedem KI-Agenten die niedrigste Stufe, die er braucht.
- Was ein KI-Agent liest, bleibt ungelesen.
- Jedes Token darf maximal 60 Aufrufe pro Minute ausführen und 250 MB E-Mails pro Tag von deinen Servern laden.
- Jede Änderung eines KI-Agenten wird im [Protokoll](/de/guides/data-locations/) vermerkt: welches Token, welche Aktion und an wen geschrieben wurde.

## Von einem anderen Gerät

catmail nimmt nur lokale Verbindungen auf `127.0.0.1` an. Um es von einem anderen Gerät zu erreichen, schalte ein Werkzeug oder einen Reverse-Proxy davor, der HTTPS und Authentifizierung hinzufügt. Mit [Tailscale](https://tailscale.com):

```sh
tailscale serve --bg 8642
```

KI-Agenten auf deinen anderen Geräten nutzen dann die von Tailscale angezeigte Adresse, etwa `https://my-computer.tailnet-name.ts.net/mcp`, mit demselben Token. Ein Cloudflare Tunnel funktioniert ebenfalls, macht catmail aber über das öffentliche Internet erreichbar, und Cloudflare sieht deine durchlaufenden E-Mails: Schütze ihn unbedingt mit Cloudflare Access.
