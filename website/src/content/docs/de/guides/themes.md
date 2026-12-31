---
title: Designs
description: Wähle die Farben von catmail oder importiere das Farbschema deines Terminals.
sidebar:
  order: 4
---

Wähle unter **Einstellungen › Darstellung** zwischen **System**, **Hell** und **Dunkel**. **System** folgt dem hellen oder dunklen Modus deines Computers. Wähle danach ein **Helles Design** und ein **Dunkles Design**: catmail verwendet das zur Darstellung passende Design.

catmail bringt eigene helle und dunkle Designs mit sowie Catppuccin Latte und Mocha, Gruvbox Light und Dark, Solarized Light und Dark, Nord, Tokyo Night und Dracula.

## Ein Design importieren

catmail kann das Farbschema deines Terminals übernehmen. Jedes Design besteht aus einer Hintergrundfarbe, einer Vordergrundfarbe und den 16 Terminalfarben — ein Schema, das dir bereits gefällt, funktioniert also auch für deine E-Mails.

1. Klicke unter **Einstellungen › Darstellung** auf **Design importieren** und wähle die Datei aus.
2. catmail zeigt das Design (oder bei mehreren Designs in einer Datei jedes einzelne) an. Klicke auf **Importieren**.

Wenn du ein einzelnes Design importierst, wendet catmail es sofort für den passenden hellen oder dunklen Modus an. Importierte Designs sind in den Listen mit **Importiert** gekennzeichnet.

catmail liest Farbschemata aus Alacritty (`.toml`), kitty (`.conf`), Ghostty, WezTerm (`.toml`), Windows Terminal (`.json`), iTerm2 (`.itermcolors`), foot (`.ini`), Xresources, base16 und base24 (`.yaml`) sowie GPUI Kit-Designs (`.json`). Es erkennt das Format anhand des Dateiinhalts, unabhängig vom Dateinamen.

## Der Design-Ordner

Importierte Designs werden als Dateien im Ordner `themes` innerhalb des [Konfigurationsordners](/de/guides/data-locations/) von catmail gespeichert. Klicke auf **Design-Ordner öffnen**, um ihn zu öffnen. Du kannst ein Design dort von Hand bearbeiten oder löschen. catmail liest den Ordner beim Start ein.
