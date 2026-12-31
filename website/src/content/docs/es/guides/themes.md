---
title: Temas
description: Elige los colores de catmail o importa el esquema de color de tu terminal.
sidebar:
  order: 4
---

En **Ajustes › Apariencia**, elige **Sistema**, **Claro** u **Oscuro**. **Sistema** sigue el modo
claro u oscuro de tu equipo. Después elige un **Tema claro** y un **Tema oscuro**: catmail usa el
que corresponda a la apariencia activa.

catmail incluye sus propios temas claro y oscuro, además de Catppuccin Latte y Mocha, Gruvbox Light
y Dark, Solarized Light y Dark, Nord, Tokyo Night y Dracula.

## Importar un tema

catmail puede usar el esquema de color de tu terminal. Cada tema se construye a partir de un color
de fondo, un color de texto y los 16 colores de terminal, así que un esquema que ya te guste también
sirve para tu correo.

1. En **Ajustes › Apariencia**, haz clic en **Importar tema** y elige el archivo.
2. catmail muestra el tema, o cada tema si el archivo contiene varios. Haz clic en **Importar**.

Cuando importas un único tema, catmail lo aplica de inmediato al modo claro u oscuro
correspondiente. Los temas importados aparecen marcados como **Importado** en las listas.

catmail lee esquemas de color de Alacritty (`.toml`), kitty (`.conf`), Ghostty, WezTerm (`.toml`),
Windows Terminal (`.json`), iTerm2 (`.itermcolors`), foot (`.ini`), Xresources, base16 y base24
(`.yaml`), y temas de GPUI Kit (`.json`). Reconoce el formato por el contenido del archivo, sea cual
sea su nombre.

## La carpeta de temas

Los temas importados se guardan como archivos en la carpeta `themes` dentro de la
[carpeta de configuración](/es/guides/data-locations/) de catmail. Haz clic en **Abrir carpeta de
temas** para abrirla. Allí puedes editar un tema a mano o eliminarlo. catmail lee la carpeta al
iniciarse.
