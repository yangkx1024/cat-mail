---
title: Instalar en macOS
description: Instala catmail en un Mac con Apple Silicon.
sidebar:
  label: macOS
---

Requiere un Mac con Apple Silicon y macOS 12 o posterior (abrir al iniciar sesión requiere macOS 13 o posterior).

## Aplicación de escritorio

1. Descarga `catmail-<version>-aarch64.dmg` desde [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest). La imagen de disco está firmada y notarizada por Apple.
2. Abre el archivo y arrastra **catmail** a **Aplicaciones**.

### Actualizaciones

Al abrirlo por segunda vez, catmail pregunta si debe buscar actualizaciones automáticamente. Cuando hay una nueva versión lista, muestra las notas de la versión e instala solo cuando confirmes. También puedes comprobarlo en cualquier momento desde el menú de la aplicación.

## Línea de comandos

Descarga `catmail-<version>-aarch64-macos.tar.gz` y coloca `catmail` en tu `PATH`.

## Contraseñas

Las contraseñas y los tokens de inicio de sesión se almacenan en el llavero de inicio de sesión de macOS.

## Desinstalar

Sal de catmail y muévelo de **Aplicaciones** a la Papelera. Para eliminar también tu correo y ajustes locales, borra `~/Library/Application Support/net.yangkx.catmail`, y elimina los elementos de `catmail` en Acceso a Llaveros para borrar las contraseñas guardadas.
