---
title: Instalar en Linux
description: Instala catmail en Linux con Flatpak o usa la línea de comandos por separado.
sidebar:
  label: Linux
---

Funciona en x86_64 y ARM64 (aarch64).

## Aplicación de escritorio

Instala con Flatpak:

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak descarga automáticamente desde Flathub el entorno de ejecución de GNOME que necesita. Una vez instalado, abre **catmail** desde tu lanzador de aplicaciones o ejecuta `flatpak run net.yangkx.catmail`.

También puedes descargar `catmail-<version>-<arch>.flatpak` desde [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) e instalarlo con `flatpak install --user`. Ambos se actualizan de la misma forma.

### Actualizaciones

catmail se actualiza mediante `flatpak update` y tu centro de software. Cuando sale una nueva versión, la aplicación también te avisa: haz clic en **Instalar actualización** y luego en **Reiniciar para actualizar**.

### Línea de comandos dentro de Flatpak

El paquete Flatpak ya incluye el comando `catmail`:

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## Línea de comandos independiente

Descarga `catmail-<version>-<arch>-linux.tar.gz` y coloca `catmail` en algún directorio de tu `PATH`. Necesita glibc 2.35 o posterior (Ubuntu 22.04 o más reciente, u otra distribución igual de reciente).

## Contraseñas

Las contraseñas y los tokens de inicio de sesión se almacenan mediante Secret Service de Linux (el gestor de credenciales estándar de tu escritorio, como GNOME Keyring o KeePassXC). La mayoría de los escritorios de Linux ya incluyen uno.

## Desinstalar

Elimina la aplicación conservando tu correo y tus ajustes (en `~/.var/app/net.yangkx.catmail/`):

```sh
flatpak uninstall --user net.yangkx.catmail
```

Para eliminar también tu correo y tus ajustes:

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
