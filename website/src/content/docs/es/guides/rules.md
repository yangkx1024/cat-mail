---
title: Reglas y remitentes bloqueados
description: Ordena automáticamente el correo entrante con reglas locales, bloquea remitentes no deseados y revisa reglas redactadas por agentes de IA.
sidebar:
  order: 3
---

Las reglas ordenan automáticamente el correo que llega a la bandeja de entrada de cada cuenta.
Bloquear un remitente mueve directamente a Correo no deseado los mensajes procedentes de las
direcciones o dominios elegidos en todas tus cuentas. Ambas funciones se ejecutan localmente en tu
dispositivo y sincronizan los cambios con tus servidores de correo. No se configura nada en el
servidor, y las reglas nunca reenvían mensajes ni los eliminan de forma permanente.

## Crear una regla

Puedes crear una regla de tres maneras:

- Abre **Ajustes › Reglas** y haz clic en **Nueva regla**.
- En la barra de herramientas de cualquier mensaje, elige **Filtrar mensajes como este** para crear
  una regla a partir de ese mensaje.
- Mientras buscas, abre el menú de filtro y elige **Crear regla desde la búsqueda**.

Rellena al menos una condición — todas las condiciones rellenadas deben cumplirse:

- **De** y **Para**: direcciones, nombres o dominios. Separa varias opciones con comas (por ejemplo,
  `news@example.com, @alerts.example.com`).
- **Asunto**, **Contiene las palabras** y **No contiene**: palabras que buscar o excluir en todo el
  mensaje, incluido su cuerpo.
- **Tiene un archivo adjunto**, **Mayor que** y **Menor que**: los tamaños admiten unidades como
  `5 MB` o `500 KB` (un número sin unidad significa megabytes).

Después elige qué hacer con el correo coincidente: **Omitir la bandeja de entrada** (archivar),
**Marcar como leído**, **Destacar**, **Mover a** una carpeta (en Gmail, **Añadir etiqueta**),
**Mover a Correo no deseado** o **Mover a la Papelera**. Cada regla puede enviar un mensaje a un
solo destino (Omitir la bandeja de entrada, una carpeta, Correo no deseado o Papelera). En Gmail
puedes combinar Omitir la bandeja de entrada con una etiqueta.

Mientras editas, catmail cuenta cuántos mensajes de la bandeja de entrada coinciden y muestra una
vista previa de los tres más recientes. Marca **Aplicar también al correo que ya está en la bandeja
de entrada** para ordenar de inmediato los mensajes coincidentes.

## Cómo se ejecutan las reglas

Las reglas pertenecen a una sola cuenta y se ejecutan de arriba abajo en **Ajustes › Reglas**. Usa
el menú de cada regla para **Subir**, **Bajar**, editar o eliminarla, o cambia su interruptor para
pausarla. También puedes arrastrar una regla sobre otra de la misma cuenta para colocarla antes o
después de ella.

- Las reglas se ejecutan sobre el correo nuevo que llega a la bandeja de entrada durante la
  sincronización, incluido el correo que llegó mientras catmail estaba cerrado. La sincronización
  inicial nunca ejecuta reglas, de modo que el correo existente no se mueve de forma inesperada.
- Cuando varias reglas coinciden con el mismo mensaje, el estado destacado, el estado leído y las
  etiquetas de Gmail se combinan; en cuanto al destino del mensaje, prevalece la primera regla
  coincidente.
- El correo que una regla saca de la bandeja de entrada o marca como leído no dispara una
  notificación de correo nuevo.
- Si se elimina una carpeta que necesita una regla, esa regla se pausa hasta que la edites y elijas
  otra carpeta.

## Remitentes bloqueados

Bloquea a un remitente desde la barra de herramientas de un mensaje (**Bloquear remitente**), o añade
una dirección (`nombre@example.com`) o un dominio entero (`@example.com`) en **Ajustes › Reglas**,
bajo **Remitentes bloqueados**.

- La lista de bloqueo es compartida por todas las cuentas y se aplica antes que cualquier regla.
  Bloquear desde un mensaje también lo mueve a Correo no deseado al instante.
- Los mensajes bloqueados muestran un aviso en la parte superior con un botón **Desbloquear**.
  También puedes quitar entradas en **Ajustes › Reglas**.

## Reglas redactadas por agentes de IA

Los agentes de IA conectados mediante [MCP](/es/guides/ai-agents/) con permiso **Leer y organizar**
o superior pueden redactar borradores de reglas y previsualizar con qué mensajes coincidirían. Un
borrador no hace nada hasta que lo apruebes:

1. Cuando un agente propone una regla, catmail te avisa y muestra un contador junto al botón de
   ajustes.
2. Abre **Ajustes › Reglas** y mira en **Pendientes de revisión** para comprobar las condiciones,
   las acciones y la vista previa de la bandeja de entrada. Si la propuesta modifica una regla
   existente, catmail resalta qué cambió.
3. Haz clic en **Aplicar** para activar la regla (y opcionalmente ordenar el correo que ya está en
   la bandeja de entrada), o haz clic en **Descartar** para rechazarla.

## Línea de comandos

También puedes gestionar reglas, revisar borradores y bloquear remitentes desde la terminal con
`catmail rules`, `catmail block`, `catmail unblock` y `catmail blocked`; consulta
[Línea de comandos](/es/guides/command-line/#reglas-y-bloqueo).
