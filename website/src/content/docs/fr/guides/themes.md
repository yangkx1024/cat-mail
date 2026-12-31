---
title: Thèmes
description: Choisissez les couleurs de catmail ou importez la palette de couleurs de votre terminal.
sidebar:
  order: 4
---

Dans **Paramètres › Apparence**, choisissez **Système**, **Clair** ou **Sombre**. **Système** suit le mode clair ou sombre de votre ordinateur. Sélectionnez ensuite un **Thème clair** et un **Thème sombre** : catmail utilise celui qui correspond à l'apparence active.

catmail inclut ses propres thèmes clair et sombre, ainsi que Catppuccin Latte et Mocha, Gruvbox Light et Dark, Solarized Light et Dark, Nord, Tokyo Night et Dracula.

## Importer un thème

catmail peut utiliser la palette de couleurs de votre terminal. Chaque thème est construit à partir d'une couleur d'arrière-plan, d'une couleur de premier plan et des 16 couleurs du terminal : une palette que vous appréciez déjà fonctionne donc aussi pour vos e-mails.

1. Dans **Paramètres › Apparence**, cliquez sur **Importer un thème** et choisissez le fichier.
2. catmail affiche le thème, ou chaque thème si le fichier en contient plusieurs. Cliquez sur **Importer**.

Lorsque vous importez un seul thème, catmail l'applique immédiatement au mode clair ou sombre correspondant. Les thèmes importés portent la mention **Importé** dans les listes.

catmail lit les palettes de couleurs d'Alacritty (`.toml`), kitty (`.conf`), Ghostty, WezTerm (`.toml`), Windows Terminal (`.json`), iTerm2 (`.itermcolors`), foot (`.ini`), Xresources, base16 et base24 (`.yaml`), ainsi que les thèmes GPUI Kit (`.json`). Il reconnaît le format à partir du contenu du fichier, quel que soit son nom.

## Le dossier des thèmes

Les thèmes importés sont enregistrés sous forme de fichiers dans le dossier `themes` à l'intérieur du [dossier de configuration](/fr/guides/data-locations/) de catmail. Cliquez sur **Ouvrir le dossier des thèmes** pour l'ouvrir. Vous pouvez y modifier un thème à la main ou le supprimer. catmail lit ce dossier au démarrage.
