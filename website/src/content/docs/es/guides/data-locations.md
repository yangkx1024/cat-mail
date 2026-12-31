---
title: Dónde están tus datos
description: Las carpetas donde catmail guarda tu correo, tus ajustes y los registros.
sidebar:
  order: 9
---

catmail guarda todo en tu dispositivo, en dos carpetas:

- **Datos**: tu correo, archivos adjuntos y el registro (`logs/catmail.log`).
- **Configuración**: los ajustes y los tokens MCP.

| Sistema | Datos | Configuración |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux (Flatpak) | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

La línea de comandos puede usar otras carpetas: `--data-dir` y `--config-dir`, o las variables de
entorno `CATMAIL_DATA_DIR` y `CATMAIL_CONFIG_DIR`.

Las contraseñas y los tokens de inicio de sesión no están en estas carpetas: se guardan en el
depósito de claves del sistema.

Para trasladar catmail a otro equipo o conservar una copia de tus cuentas, reglas y borradores, no
copies estas carpetas directamente; utiliza en su lugar
[Copia de seguridad y restauración](/es/guides/backup/).

Solo una instancia de catmail puede usar una carpeta de datos a la vez. Mientras la aplicación esté
ejecutándose, incluso en segundo plano, la línea de comandos no puede abrir la misma carpeta, salvo
para `catmail mcp token`.
