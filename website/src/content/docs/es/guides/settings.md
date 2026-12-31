---
title: Ajustes
description: Qué hace cada sección de los ajustes de catmail.
sidebar:
  order: 2
---

Abre los ajustes con `Ctrl+,` (`Cmd+,` o **Ajustes…** en el menú de la aplicación en Mac) o con el
icono de engranaje en la parte inferior de la barra lateral. Cada cambio surte efecto al instante
en todas las ventanas abiertas.

## General

- **Idioma**: el del sistema, o inglés, chino simplificado, chino tradicional, japonés o español.
- **Abrir al iniciar sesión**: catmail se inicia al abrir tu sesión. Si está activado seguir
  ejecutándose al cerrar la ventana, se inicia en segundo plano sin abrir ninguna ventana.
- **Seguir ejecutándose al cerrar la ventana** (activado por defecto): catmail permanece en la
  bandeja del sistema o barra de menús, mantiene tu correo sincronizado y envía lo que haya en la
  bandeja de salida. Para salir, usa el menú de la bandeja o pulsa `Ctrl+Q`. Cuando está
  desactivado, cerrar la última ventana cierra catmail.
- **Notificar correo nuevo** (activado por defecto).
- **Copia de seguridad**: **Crear copia de seguridad** guarda tus cuentas, reglas, borradores,
  plantillas y ajustes en un archivo, y **Restaurar** recupera tus datos desde una copia de
  seguridad; consulta [Copia de seguridad y restauración](/es/guides/backup/). **Crear copia de
  seguridad** te pregunta si deseas incluir el correo descargado y las contraseñas. Si incluyes las
  contraseñas, la copia se cifra con una frase de contraseña que tú introduces.

## Apariencia

Elige **Sistema**, **Claro** u **Oscuro**, y un tema para cada modo. Consulta
[Temas](/es/guides/themes/).

**Tamaño del texto** hace que el texto de la aplicación sea más pequeño o más grande;
**Predeterminado** sigue el tamaño de texto de tu sistema. `Ctrl++`, `Ctrl+-` y `Ctrl+0` lo cambian
desde cualquier ventana. Los mensajes conservan el tamaño con el que fueron escritos.

## Cuentas

- **Añadir cuenta** abre el mismo inicio de sesión que la primera vez que abriste catmail.
- **Eliminar cuenta** borra el correo, los borradores y la bandeja de salida de esa cuenta en este
  equipo, y elimina su contraseña o inicio de sesión del depósito de claves del sistema (Llavero en
  macOS, Administrador de credenciales en Windows o depósito de claves en Linux). No cambia nada en
  el servidor.
- **Cambiar contraseña** (el botón de la llave) guarda una nueva contraseña para una cuenta que
  inicia sesión con contraseña, o para una dirección de envío con credenciales propias, después de
  cambiarla en tu proveedor. Se guarda una vez que el servidor la acepta.
- **Añadir dirección de envío** permite que una cuenta envíe desde otra dirección a través del
  servidor SMTP propio de esa dirección. **Establecer como predeterminada** elige desde qué
  dirección salen los mensajes nuevos. Si eliminas una dirección, los borradores que la usaban se
  enviarán desde tu dirección predeterminada.
- **El servidor guarda en Enviados**: actívalo para una dirección de envío cuyo servidor ya guarda
  una copia de lo enviado en Enviados (como hace Gmail), para que catmail no guarde una segunda
  copia.

## Lectura

- **Mostrar siempre el panel de lectura** (desactivado por defecto): mantiene visible el diseño de
  tres paneles incluso cuando no hay ningún mensaje seleccionado. Cuando está desactivado, el panel
  de lectura se abre al seleccionar un mensaje y se cierra al quitar la selección.
- **Agrupar mensajes por conversación** (activado por defecto): agrupa los mensajes de un hilo en
  una sola fila con su número de mensajes, y aplica las acciones sobre esa fila a todos sus mensajes
  en la carpeta. En el lector, los mensajes anteriores y más recientes de la conversación aparecen
  junto al mensaje abierto.
- **Marcar los mensajes como leídos al abrirlos** (activado por defecto).
- **Imágenes remotas**: los mensajes se abren sin cargar nada de internet. Para ver las imágenes de
  un mensaje, elige **Mostrar imágenes remotas** dentro de él. Las imágenes que decidiste mostrar se
  guardan en este equipo y vuelven a aparecer al instante sin descargarse otra vez. **Borrar caché
  de imágenes** las elimina.

## Reglas

Ordena automáticamente el correo entrante, revisa las reglas redactadas por agentes de IA y gestiona
los remitentes bloqueados. Consulta [Reglas y remitentes bloqueados](/es/guides/rules/).

## Plantillas

Crea, edita y elimina plantillas de mensajes y respuestas rápidas reutilizables con nombre, asunto
predeterminado y texto del mensaje. En cuanto tengas al menos una plantilla, aparecerá un menú
**Plantillas** al redactar para insertar el texto en la posición del cursor; el asunto de la
plantilla rellena la línea de asunto solo cuando está vacía, así que las respuestas conservan su
asunto. Las plantillas se guardan con tus ajustes y se incluyen en las copias de seguridad.

## Agentes

Permite que los agentes de IA utilicen tu correo mediante MCP. Consulta
[Agentes de IA (MCP)](/es/guides/ai-agents/).

## Acerca de

Muestra la versión instalada, el commit de compilación y enlaces al proyecto.
