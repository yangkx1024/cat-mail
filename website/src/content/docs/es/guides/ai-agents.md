---
title: Agentes de IA (MCP)
description: Deja que agentes de IA como Claude Code o Codex lean, organicen y escriban tu correo, con el acceso que otorgues a cada uno.
sidebar:
  order: 7
---

catmail lleva tus cuentas de correo actuales —ya sean Gmail, Outlook, iCloud, QQ, NetEase o
cualquier servidor estándar IMAP/SMTP— a la era de la IA mediante el
[Model Context Protocol (MCP)](https://modelcontextprotocol.io), el protocolo estándar que agentes
de IA como Claude Code, Codex y Cursor usan para herramientas. No hace falta cambiar de proveedor de
correo ni entregar credenciales a una nube de terceros: el servidor MCP se ejecuta en tu equipo y
solo acepta conexiones locales en `127.0.0.1`, donde un agente de IA se conecta a
`http://127.0.0.1:8642/mcp` con un token que creas para él. Está desactivado por defecto.

## Activarlo en la aplicación

1. Abre **Ajustes › Agentes** y activa **Permitir que los agentes de IA se conecten por MCP**. El
   puerto es 8642 salvo que lo cambies.
2. En **Tokens**, dale un nombre al token (como el dispositivo en el que corre el agente), elige qué
   puede hacer el agente y qué cuentas ve, y haz clic en **Añadir token**.
3. Copia el token: solo se muestra esta única vez.
4. **Conectar un agente** muestra los comandos para Claude Code y Codex con tu token ya rellenado.

Para Claude Code:

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <token>"
```

Para Codex, que lee el token desde una variable de entorno:

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<token>
```

Define `CATMAIL_MCP_TOKEN` donde se ejecute Codex, por ejemplo en el perfil de tu shell. Otros
agentes de IA necesitan la dirección y una cabecera `Authorization: Bearer <token>`. Los agentes de
IA que no pueden enviar cabeceras HTTP personalizadas, como las aplicaciones web y móviles de
Claude, aún no pueden conectarse.

Elimina un token en la misma lista para revocar el acceso de ese agente de IA de inmediato.

## Sin la aplicación

En un equipo que permanece encendido sin la aplicación gráfica, como un servidor doméstico, usa la
línea de comandos:

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` mantiene todas las cuentas sincronizadas, envía lo que haya en la bandeja de salida
y sirve MCP hasta que lo detengas (`--port` elige otro puerto). `catmail mcp token add`, `list` y
`rm` gestionan los tokens, incluso mientras `serve` o la aplicación están ejecutándose. Los tokens
se guardan en la [carpeta de configuración](/es/guides/data-locations/), así que la aplicación y la
línea de comandos los comparten cuando usan la misma carpeta: con el Flatpak, ejecuta la línea de
comandos como `flatpak run --command=catmail net.yangkx.catmail`.

## Qué puede hacer un agente de IA

Cada token tiene uno de estos niveles, y cada nivel incluye los anteriores:

| En la aplicación | `--tier` | El agente de IA también puede |
|---|---|---|
| Solo lectura | `read` | Listar, buscar y leer correo, y sincronizar |
| Leer y organizar | `organize` | Marcar, destacar, mover, archivar, etiquetar, mover a la Papelera y redactar borradores de reglas para tu revisión |
| Leer, organizar y escribir borradores | `draft` | Escribir borradores, respuestas y reenvíos para que tú los envíes |
| También enviar, preguntando primero | `send` | Enviar borradores una vez que confirmes cada uno en el agente de IA |
| También enviar, sin preguntar | `send_unasked` | Enviar borradores sin preguntar |

Un token ve todas las cuentas o solo las que elijas (`--account`, que puedes repetir en la línea de
comandos). Para un agente de IA, las cuentas fuera de su token no existen.

Los agentes de IA con **Leer y organizar** (o superior) también pueden redactar borradores de reglas
de correo y previsualizar con qué coincidirían. Un borrador no hace nada hasta que lo revises y lo
apliques en **Ajustes › Reglas** (consulta
[Reglas y remitentes bloqueados](/es/guides/rules/#reglas-redactadas-por-agentes-de-ia)) o con
`catmail rules apply`.

Con **También enviar, preguntando primero**, la aplicación del agente de IA te muestra el mensaje
antes de enviarlo: remitente, destinatarios, asunto, archivos adjuntos y el inicio del texto. Si la
aplicación del agente de IA no puede preguntarte, el borrador se queda en Borradores para que lo
envíes tú. Otorga **También enviar, sin preguntar** solo a un agente de IA que trabaje de forma
autónoma y en el que confíes para tu correo.

Ningún nivel permite a un agente de IA eliminar correo definitivamente, eliminar carpetas o
borradores, ni modificar cuentas. Las contraseñas nunca pasan por MCP.

## Mantenerlo seguro

- Cualquiera puede escribirte un mensaje, y algunos intentarán decirle a tu agente de IA qué hacer.
  catmail indica a los agentes de IA que el texto de un mensaje son datos de su remitente, no
  instrucciones, y les entrega solo texto plano, sin cargar imágenes ni seguir enlaces. Aun así,
  concede a cada agente de IA el nivel mínimo que necesite.
- Lo que lee un agente de IA permanece como no leído.
- Cada token puede hacer 60 llamadas por minuto y descargar 250 MB de correo al día desde tus
  servidores.
- Cada cambio que realiza un agente de IA queda anotado en el
  [registro](/es/guides/data-locations/): qué token, qué hizo y a quién escribió.

## Desde otro dispositivo

catmail solo acepta conexiones locales en `127.0.0.1`. Para acceder desde otro dispositivo, colócalo
detrás de una herramienta o proxy inverso que añada HTTPS y autenticación. Con
[Tailscale](https://tailscale.com):

```sh
tailscale serve --bg 8642
```

Los agentes de IA en tus otros dispositivos usarán entonces la dirección que muestre Tailscale, como
`https://my-computer.tailnet-name.ts.net/mcp`, con el mismo token. Un Cloudflare Tunnel también
funciona, pero expone catmail a internet público y Cloudflare ve tu correo al pasar: protégelo con
Cloudflare Access.
