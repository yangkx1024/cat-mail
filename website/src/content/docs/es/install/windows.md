---
title: Instalar en Windows
description: Instala catmail en Windows 10 u 11 (x64 o ARM64).
sidebar:
  label: Windows
---

Funciona en Windows 10 y 11, tanto en equipos x64 como ARM64.

## Aplicación de escritorio

1. Descarga el instalador desde [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest): `catmail-<version>-x86_64-setup.exe` para la mayoría de los PC, o `catmail-<version>-aarch64-setup.exe` para ARM64.
2. Ejecútalo. catmail se instala solo para tu usuario, sin pedir permisos de administrador. Si a Windows 10 le falta WebView2 (el componente web de Microsoft que se usa para mostrar los cuerpos de los mensajes), el instalador lo añade por ti.

Como el instalador todavía no tiene firma de código (un certificado de desarrollador de Windows), Windows SmartScreen puede mostrar una advertencia: haz clic en **Más información** y luego en **Ejecutar de todas formas**.

### Actualizaciones

Cuando sale una nueva versión, catmail te avisa. Haz clic en **Instalar actualización** para descargarla y luego en **Reiniciar para actualizar**.

## Línea de comandos

Descarga `catmail-<version>-<arch>-windows.zip` y coloca `catmail.exe` en tu `PATH`.

## Contraseñas

Las contraseñas y los tokens de inicio de sesión se almacenan en el Administrador de credenciales de Windows.

## Desinstalar

Desinstala catmail desde **Configuración › Aplicaciones › Aplicaciones instaladas**. Tu correo, ajustes y contraseñas permanecen intactos; los archivos locales están en `%APPDATA%\yangkx\catmail`.
