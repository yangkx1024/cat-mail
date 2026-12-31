---
title: Copia de seguridad y restauración
description: Guarda tus cuentas, reglas, borradores y ajustes en un solo archivo y restáuralos en este u otro equipo.
sidebar:
  order: 8
---

Una copia de seguridad es un único archivo (`.catmailbackup`) con aquello que ningún servidor de
correo guarda por ti:

- tus cuentas y las direcciones desde las que envían;
- reglas y remitentes bloqueados;
- borradores y la bandeja de salida, con sus archivos adjuntos;
- ajustes (incluidas las plantillas), temas importados y tokens MCP.

Por defecto, una copia de seguridad **no contiene correo**. Tus mensajes permanecen en tus
servidores de correo y vuelven al sincronizar, salvo que elijas
[incluir el correo descargado](#incluir-el-correo-descargado).

Una copia de seguridad tampoco contiene **contraseñas** salvo que elijas
[incluir contraseñas](#incluir-contraseñas). Los tokens de inicio de sesión de Google y Microsoft no
se incluyen nunca; se quedan en el depósito de claves de tu sistema.

Las copias de seguridad sin contraseñas no están cifradas. Cualquiera que abra el archivo puede leer
tus borradores y direcciones (y tu correo, si está incluido), así que guárdalo en un lugar privado.

## Crear copia de seguridad

- En la aplicación: **Ajustes › General › Crear copia de seguridad** y elige dónde guardar el
  archivo.
- En la línea de comandos: `catmail backup ~/Backups` escribe
  `catmail-<date>-<time>.catmailbackup` en esa carpeta; indica un nombre de archivo en su lugar para
  elegirlo tú mismo. Nunca sobrescribe un archivo existente.

### Incluir el correo descargado

Una copia de seguridad puede llevar consigo el correo que catmail ha descargado en este equipo, para
que tras restaurar no haya que volver a descargarlo y la búsqueda funcione al instante. En ese caso,
el archivo tendrá un tamaño parecido al de la carpeta de datos de catmail y tardará un rato en
escribirse: catmail muestra el progreso mientras escribe, y **Cancelar** (`Ctrl+C` en la línea de
comandos) lo detiene sin escribir ningún archivo.

- En la aplicación: elige **Crear copia de seguridad** y activa **Incluir el correo descargado** en
  el diálogo.
- En la línea de comandos: `catmail backup --full FILE`.

Es una copia de lo que estaba descargado, no un archivo completo de tus buzones: los mensajes que
catmail no había descargado no están ahí, y los servidores siguen siendo el lugar donde se guarda tu
correo.

### Incluir contraseñas

Las contraseñas de aplicación suelen mostrarse una sola vez, por lo que una copia de seguridad puede
incluir las contraseñas de tus cuentas. Todo el archivo se cifra entonces con una frase de
contraseña que tú eliges:

- En la aplicación: elige **Crear copia de seguridad**, activa **Incluir contraseñas** en el diálogo
  e introduce la frase de contraseña dos veces.
- En la línea de comandos: `catmail backup --passwords FILE` pide la frase de contraseña dos veces
  (`--passphrase-stdin` la lee desde la entrada estándar).

Restaurar requiere la misma frase de contraseña, y **una frase de contraseña olvidada no se puede
recuperar**. Los inicios de sesión con Google o Microsoft nunca van en una copia de seguridad:
vuelves a iniciar sesión después de restaurar. Las copias de seguridad cifradas usan el formato de
cifrado [age](https://age-encryption.org), así que también puedes abrirlas con la herramienta `age`.

## Restaurar

Restaurar sustituye todo lo que catmail tiene en este equipo: las cuentas con sus reglas y
borradores, la bandeja de salida, los ajustes y el correo guardado aquí.

- En la aplicación: **Ajustes › General › Restaurar**, o **Restaurar desde una copia de seguridad**
  en la página de inicio de sesión de una instalación nueva. catmail muestra la fecha y las cuentas
  de la copia, pide confirmación y después se reinicia.
- En la línea de comandos: `catmail restore FILE`. Pregunta antes de sustituir las cuentas que haya
  (`--replace` omite la pregunta). `catmail restore --check FILE` lee todo el archivo e indica qué
  contiene, sin cambiar nada.
- Una copia de seguridad cifrada pide primero su frase de contraseña (en la línea de comandos,
  `--passphrase-stdin` la lee de la entrada estándar).
- Una copia de seguridad con correo tarda un rato en leerse: catmail muestra el progreso mientras la
  lee, y cancelar deja todo como estaba.

Si la aplicación ya no puede abrir sus datos (dañados o creados por una versión más nueva de
catmail), su ventana explica por qué y ofrece **Restaurar desde una copia de seguridad** allí mismo;
`catmail restore` también funciona en ese caso.

Si no se pueden volver a escribir los ajustes de la copia de seguridad, catmail te avisa antes de
reiniciar: las cuentas, reglas y borradores se restauran igualmente, y volver a restaurar la copia
más tarde recupera los ajustes.

## Después de restaurar

- El correo vuelve a descargarse al sincronizarse las cuentas. Si la copia incluía el correo
  descargado, ese correo está disponible al instante y solo se descarga lo que llegó después.
- Las contraseñas que venían en la copia se guardan en el depósito de claves de este equipo: esas
  cuentas no necesitan nada más.
- Sin ellas, en el mismo equipo el depósito de claves suele conservar tus contraseñas y no hace
  falta nada más. Las contraseñas guardadas están vinculadas a la dirección del servidor para la que
  se crearon: si la dirección del servidor cambió, o catmail no pudo leer los datos anteriores para
  comparar, te volverá a pedir la contraseña. En otro equipo, cada cuenta te lo pide una vez:
  **Introducir contraseña** en la barra lateral (o `catmail account password`), e **Iniciar sesión
  de nuevo** para una cuenta iniciada con Google o Microsoft.
- Los mensajes que esperaban en la bandeja de salida no se envían solos: el equipo en el que se creó
  la copia pudo haberlos enviado desde entonces. Se quedan en la bandeja de salida para que los
  envíes de nuevo o los canceles.
- Una copia de seguridad creada por una versión más nueva de catmail no puede restaurarse en una más
  antigua: actualiza primero catmail.
