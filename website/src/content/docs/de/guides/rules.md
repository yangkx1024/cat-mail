---
title: Regeln und blockierte Absender
description: Eingehende E-Mails automatisch mit lokalen Regeln sortieren, unerwünschte Absender blockieren und von KI-Agenten vorgeschlagene Regeln prüfen.
sidebar:
  order: 3
---

Regeln sortieren E-Mails, die im Posteingang eines Kontos ankommen, automatisch. Das Blockieren eines Absenders verschiebt Nachrichten von gewählten Adressen oder Domains über alle Konten hinweg direkt in den Spam. Beides läuft lokal auf deinem Gerät und synchronisiert die Änderungen zurück zu deinen Mailservern. Auf dem Server wird nichts konfiguriert, und Regeln leiten Nachrichten niemals weiter und löschen sie niemals endgültig.

## Eine Regel erstellen

Du kannst eine Regel auf drei Arten erstellen:

- Öffne **Einstellungen › Regeln** und klicke auf **Neue Regel**.
- Wähle in der Symbolleiste einer Nachricht **Ähnliche Nachrichten filtern**, um eine Regel aus dieser Nachricht zu starten.
- Öffne während einer Suche das Filtermenü und wähle **Regel aus Suche erstellen**.

Fülle mindestens eine Bedingung aus — alle ausgefüllten Bedingungen müssen zutreffen:

- **Von** und **An**: Adressen, Namen oder Domains. Trenne Alternativen durch Kommas (zum Beispiel `news@example.com, @alerts.example.com`).
- **Betreff**, **Enthält die Wörter** und **Enthält nicht**: Wörter, die in der Nachricht inklusive Nachrichtentext vorkommen oder ausgeschlossen sein müssen.
- **Hat einen Anhang**, **Größer als** und **Kleiner als**: Größen akzeptieren Einheiten wie `5 MB` oder `500 KB` (eine Zahl ohne Einheit steht für Megabyte).

Wähle anschließend aus, was mit zutreffenden Nachrichten geschehen soll: **Posteingang überspringen** (archivieren), **Als gelesen markieren**, **Markieren**, **Verschieben nach** in einen Ordner (bei Gmail: **Label hinzufügen**), **In Spam verschieben** oder **In Papierkorb verschieben**. Jede Regel kann eine Nachricht nur an ein Ziel schicken (Posteingang überspringen, ein Ordner, Spam oder Papierkorb). Bei Gmail kannst du „Posteingang überspringen“ mit einem Label kombinieren.

Während du die Regel bearbeitest, zählt catmail, wie viele Nachrichten im Posteingang zutreffen, und zeigt die drei neuesten als Vorschau. Aktiviere **Auch auf Nachrichten anwenden, die bereits im Posteingang sind**, um zutreffende Nachrichten sofort zu sortieren.

## Wie Regeln ausgeführt werden

Regeln gehören zu einem einzelnen Konto und laufen unter **Einstellungen › Regeln** von oben nach unten. Über das Menü jeder Regel kannst du sie **Nach oben** oder **Nach unten** verschieben, bearbeiten oder löschen oder sie per Schalter pausieren. Du kannst eine Regel auch per Drag-and-drop auf eine andere desselben Kontos ziehen, um sie davor oder dahinter einzuordnen.

- Regeln laufen auf neuen Nachrichten, die während der Synchronisierung im Posteingang eintreffen — einschließlich Nachrichten, die ankamen, während catmail geschlossen war. Bei der Erstsynchronisierung laufen Regeln nie, damit vorhandene E-Mails nicht unerwartet verschoben werden.
- Wenn mehrere Regeln auf dieselbe Nachricht zutreffen, werden Markierungen, Lesestatus und Gmail-Labels kombiniert; für das Ziel der Nachricht gewinnt die erste zutreffende Regel.
- Nachrichten, die eine Regel aus dem Posteingang entfernt oder als gelesen markiert, lösen keine Benachrichtigung über neue Nachrichten aus.
- Wird ein Ordner gelöscht, den eine Regel benötigt, pausiert diese Regel, bis du sie bearbeitest und einen anderen Ordner wählst.

## Blockierte Absender

Blockiere einen Absender über die Symbolleiste einer Nachricht (**Absender blockieren**) oder füge eine Adresse (`name@example.com`) bzw. eine ganze Domain (`@example.com`) unter **Einstellungen › Regeln** im Abschnitt **Blockierte Absender** hinzu.

- Die Sperrliste gilt gemeinsam für alle Konten und greift vor allen Regeln. Blockierst du direkt aus einer Nachricht heraus, wird diese Nachricht sofort in den Spam verschoben.
- Blockierte Nachrichten zeigen oben ein Banner mit der Schaltfläche **Blockierung aufheben**. Einträge lassen sich auch unter **Einstellungen › Regeln** entfernen.

## Von KI-Agenten vorgeschlagene Regeln

KI-Agenten, die über [MCP](/de/guides/ai-agents/) mindestens die Berechtigung **Lesen und organisieren** haben, können Regeln entwerfen und vorab prüfen, welche Nachrichten zutreffen würden. Ein Entwurf tut nichts, bevor du ihn freigibst:

1. Schlägt ein Agent eine Regel vor, benachrichtigt dich catmail und zeigt neben der Schaltfläche für die Einstellungen einen Zähler an.
2. Öffne **Einstellungen › Regeln** und prüfe unter **Wartet auf Prüfung** Bedingungen, Aktionen und die Posteingangsvorschau. Ändert der Vorschlag eine bestehende Regel, hebt catmail hervor, was sich geändert hat.
3. Klicke auf **Anwenden**, um die Regel zu aktivieren (und optional bereits im Posteingang liegende Nachrichten zu sortieren), oder auf **Verwerfen**, um den Vorschlag abzulehnen.

## Kommandozeile

Du kannst Regeln, Regelentwürfe und blockierte Absender auch im Terminal mit `catmail rules`, `catmail block`, `catmail unblock` und `catmail blocked` verwalten; siehe [Kommandozeile](/de/guides/command-line/#regeln-und-blockieren).
