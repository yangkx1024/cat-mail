---
title: Línea de comandos
description: Lee, escribe y organiza tu correo desde la terminal con el comando catmail.
sidebar:
  order: 6
---

`catmail` hace en la terminal lo mismo que la aplicación: añadir cuentas, sincronizar, leer, buscar,
escribir y organizar el correo. Viene incluido con el Flatpak
(`flatpak run --command=catmail net.yangkx.catmail`) y como descarga independiente para cada
sistema; consulta [Descargar](/es/download/).

Ejecuta `catmail --help`, o `catmail <command> --help`, para ver todas las opciones. Los mensajes se
identifican por el ID que muestra `catmail ls`. Si tienes más de una cuenta, pasa `-a <address>`
para elegir una cuando un comando te lo pida.

## Cuentas

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

Con contraseña, `account add` te la pide o la lee de la primera línea de la entrada estándar con
`--password-stdin`. Los servidores usan TLS en los puertos 993 y 465 salvo que indiques otra cosa
(`--imap-security`, `--smtp-security`, `--imap-port`, `--smtp-port`). La cuenta solo se guarda
cuando los servidores aceptan el inicio de sesión. Cuando cambies la contraseña en tu proveedor,
`catmail account password <account>` guarda la nueva.

`--oauth google` o `--oauth microsoft` abre tu navegador para iniciar sesión. Si este equipo no
tiene navegador (por ejemplo, un servidor remoto), abre la URL impresa en el navegador de otro
dispositivo, completa el inicio de sesión y pega la URL de redirección final de vuelta en la
terminal. Cuando caduque un inicio de sesión, `catmail account reauth <account>` vuelve a iniciar
sesión.

`catmail identity add` añade otra dirección desde la que enviar, y `catmail identity password <id>`
establece una nueva contraseña o clave API SMTP para ella; `catmail identity --help` muestra el
resto de opciones.

## Sincronizar y leer

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:alex "quarterly report"
```

- `sync` descarga las carpetas y la lista de mensajes una vez. `watch` mantiene todas las cuentas
  sincronizadas hasta que pulses `Ctrl+C`.
- `ls` sin carpeta lista las carpetas. En una lista de mensajes, `*` indica no leído, `!` destacado
  y `@` archivos adjuntos. `--only` acepta `unread`, `read`, `flagged` o `unflagged`, también en
  `search`.
- `read` descarga el mensaje si hace falta y muestra su texto. Leer un mensaje no lo marca como
  leído; ejecuta `catmail mark 42 --read` para hacerlo. `--save` guarda los archivos adjuntos en
  una carpeta.
- `search` busca en asuntos, direcciones y en el texto descargado de los mensajes. Deben coincidir
  todas las palabras; `from:`, `to:` y `subject:` buscan en un solo campo. El texto en chino,
  japonés y coreano admite coincidencias parciales (subcadenas). `--server` pregunta también a los
  servidores por mensajes cuyo texto aún no se haya descargado.

## Escribir y enviar

```sh
catmail compose --to sam@example.com -s "Weekly report" --body-file report.txt --attach report.pdf
catmail reply 42 --all --body "Thanks!"
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`, `reply` y `forward` guardan un borrador para que puedas revisarlo primero; añade `--send`
para enviarlo al instante. `--body-file -` lee el texto de la entrada estándar.

Lo que envías pasa por la bandeja de salida. `catmail outbox` lista lo que aún no se ha enviado. Si
la conexión se corta justo cuando el mensaje se entrega al servidor, catmail no puede saber si llegó
y nunca vuelve a enviarlo por su cuenta: compruébalo con algún destinatario y usa luego
`catmail outbox mark-sent` o `catmail outbox retry`.

## Organizar

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` mueve los mensajes a la Papelera; `--permanent` los elimina definitivamente. `label` es para
Gmail.

Los cambios se aplican primero en tu equipo y llegan al servidor justo después. Si no es posible
contactar con el servidor, quedan en espera: `catmail ops` los lista y `catmail sync` o
`catmail ops flush` los envía.

## Reglas y bloqueo

```sh
catmail rules list
catmail rules preview --from newsletters@example.com --larger 5M
catmail rules add --from newsletters@example.com --archive --read --apply-to-inbox
catmail rules drafts
catmail rules apply 3
catmail block spam@example.com
catmail block @spam-domain.example
catmail blocked
```

`catmail rules` gestiona las reglas locales de cada cuenta (`list`, `add`, `edit`, `mv`, `enable`,
`disable`, `rm`, `run`, `preview`) y revisa las reglas redactadas por agentes de IA (`drafts`,
`apply`, `discard`). `catmail block`, `unblock` y `blocked` gestionan la lista de bloqueo compartida
entre todas las cuentas; consulta [Reglas y remitentes bloqueados](/es/guides/rules/).

## Copia de seguridad y restauración

```sh
catmail backup ~/Backups                 # escribe catmail-<fecha>-<hora>.catmailbackup allí
catmail backup --full ~/Backups          # incluye también el correo descargado aquí
catmail backup --passwords ~/Backups     # incluye las contraseñas, cifradas con la frase que pida
catmail restore --check FILE             # lee todo el archivo y muestra qué contiene
catmail restore FILE                     # reemplaza los datos de este equipo; --replace no pregunta
```

Una copia de seguridad incluye tus cuentas, reglas, borradores, bandeja de salida y ajustes; el
correo solo con `--full`, y las contraseñas solo con `--passwords` (al restaurar pedirá entonces la
frase de contraseña; `--passphrase-stdin` la lee de la entrada estándar); consulta
[Copia de seguridad y restauración](/es/guides/backup/). Después de restaurar en otro equipo,
`catmail sync` indica qué cuentas necesitan `catmail account password` o `catmail account reauth`.

## Scripts

Añade `--json` a cualquier comando para obtener una salida legible por programas. El código de
salida indica qué ocurrió:

| Código | Significado |
|---|---|
| `0` | Completado |
| `1` | Error |
| `2` | Uso incorrecto |
| `3` | En cola localmente; ejecuta `catmail sync`, `ops flush` u `outbox flush` para terminar |
| `4` | Un mensaje puede haberse entregado o no: consulta `catmail outbox` |

## Mientras la aplicación está abierta

Solo un proceso de `catmail` puede acceder a tus datos de correo a la vez. Mientras la aplicación
esté ejecutándose (incluso en segundo plano), la línea de comandos no puede abrir la misma carpeta
de datos e informa de un error. Cierra primero la aplicación o deja que tus scripts y agentes de IA
se conecten a ella mediante [MCP](/es/guides/ai-agents/). En un equipo sin la aplicación de
escritorio, ejecuta `catmail watch` para mantener el correo sincronizado, o `catmail serve` para
sincronizar y servir MCP.

`--data-dir` y `--config-dir` (o `CATMAIL_DATA_DIR` y `CATMAIL_CONFIG_DIR`) apuntan la línea de
comandos a otras carpetas; consulta [Dónde están tus datos](/es/guides/data-locations/).
