---
title: Themes
description: Pick catmail's colors, or import the color scheme of your terminal.
sidebar:
  order: 4
---

In **Settings › Appearance**, choose **System**, **Light** or **Dark**. **System** follows your
computer's light or dark mode. Then pick a **Light theme** and a **Dark theme**: catmail uses the one
that matches the appearance.

catmail comes with its own light and dark themes, plus Catppuccin Latte and Mocha, Gruvbox Light and
Dark, Solarized Light and Dark, Nord, Tokyo Night and Dracula.

## Import a theme

catmail can use the color scheme of your terminal. Every theme is made from a background, a
foreground and the 16 terminal colors, so a scheme you already like works for your mail too.

1. In **Settings › Appearance**, click **Import theme** and choose the file.
2. catmail shows the theme, or each theme if the file has several. Click **Import**.

When you import a single theme, catmail applies it right away to the matching light or dark mode.
Imported themes are marked **Imported** in the lists.

catmail reads color schemes from Alacritty (`.toml`), kitty (`.conf`), Ghostty, WezTerm (`.toml`),
Windows Terminal (`.json`), iTerm2 (`.itermcolors`), foot (`.ini`), Xresources, base16 and base24
(`.yaml`), and GPUI Kit themes (`.json`). It recognizes the format from what's in the file, whatever
the file is called.

## The themes folder

Imported themes are saved as files in the `themes` folder inside catmail's
[configuration folder](/guides/data-locations/). Click **Open themes folder** to open it. You can
edit a theme there by hand or delete it. catmail reads the folder when it starts.
