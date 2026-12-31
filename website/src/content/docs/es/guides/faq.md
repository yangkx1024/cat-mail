---
title: Preguntas frecuentes
description: Respuestas a preguntas habituales sobre catmail.
sidebar:
  order: 10
---

## ¿Está hecho catmail con Electron?

No. catmail está escrito en Rust usando el conjunto de herramientas de interfaz nativo de cada
sistema (GTK 4 en Linux, AppKit en macOS y Win32 en Windows). Los cuerpos de los mensajes se
renderizan en la vista web del sistema (`WebKitGTK`, `WKWebView` o `WebView2`) sin empaquetar
Chromium.

## ¿Qué proveedores de correo admite catmail?

catmail funciona con cualquier servidor estándar IMAP y SMTP. Google (Gmail y Google Workspace) y
Microsoft (Outlook.com y Microsoft 365) admiten inicio de sesión OAuth 2.0 mediante el navegador,
las etiquetas de Gmail se conservan de forma nativa y proveedores como iCloud Mail, QQ Mail y
NetEase Mail se conectan con una contraseña de aplicación; consulta
[Primeros pasos](/es/guides/getting-started/).

## ¿Puedo usar catmail con agentes de IA como Claude Code, Codex o Cursor?

Sí. catmail incluye un servidor local del Model Context Protocol (MCP) integrado que solo escucha en
`127.0.0.1` y está desactivado por defecto, permitiéndote conectar cualquiera de tus cuentas
tradicionales IMAP/SMTP, Gmail u Outlook a agentes de IA sin cambiar de proveedor ni subir
credenciales a un servicio en la nube. Cada agente recibe su propio token limitado a las cuentas
elegidas y a uno de cinco niveles de permisos, desde solo lectura hasta envío, con confirmación
antes de enviar por defecto; consulta [Agentes de IA (MCP)](/es/guides/ai-agents/).

## ¿Funciona catmail sin conexión y admite búsqueda de texto completo CJK?

Sí. Todo el correo sincronizado se guarda localmente en SQLite para que puedas leer, buscar y
organizar sin conexión a internet, incluida la búsqueda de texto completo en inglés, chino, japonés
y coreano. Los cambios realizados sin conexión se ponen en cola localmente y se sincronizan al
volver a conectarte.

## ¿Admite catmail vista de conversaciones, carpetas unificadas y diseño de tres paneles?

Sí. Los mensajes de un hilo se agrupan en conversaciones por defecto (puede desactivarse en
**Ajustes › Lectura**), mostrando mensajes anteriores y más recientes en el lector y plegando
automáticamente el texto citado final. Cuando añades varias cuentas, **Carpetas unificadas** combina
sus carpetas y etiquetas en la parte superior de la barra lateral. El panel de lectura es plegable
por defecto, o puedes activar **Mostrar siempre el panel de lectura** en **Ajustes › Lectura** para
un diseño permanente de tres paneles; la ventana recuerda su tamaño, posición y ancho de paneles.

## ¿Incluye catmail calendario, gestor de contactos o cifrado PGP?

No. catmail se centra en ofrecer correo rápido y local-first con una aplicación de escritorio, una
[interfaz de línea de comandos](/es/guides/command-line/) y
[soporte MCP local](/es/guides/ai-agents/). No incluye calendario, lector RSS ni cifrado PGP/S/MIME.

## ¿Pasa mi correo por algún servidor de catmail?

No. catmail no tiene servidores: se comunica directamente con tu proveedor de correo y guarda tu
correo, ajustes y registro [en tu dispositivo](/es/guides/data-locations/). La
[política de privacidad](/es/privacy/) enumera todo aquello a lo que se conecta.

## Iniciar sesión con Google no me funciona

Mientras Google revisa catmail, iniciar sesión con Google solo funciona para usuarios de prueba.
Hasta entonces, añade Gmail con una contraseña de aplicación: consulta
[Primeros pasos](/es/guides/getting-started/#gmail).

## Mis etiquetas de Gmail aparecen como carpetas

catmail muestra las etiquetas de Gmail bajo **Etiquetas** cuando Gmail permite que IMAP vea Todo el
correo. Si no es así, la barra lateral lo avisa y las etiquetas aparecen como carpetas. En los
ajustes de Gmail, dentro de **Etiquetas**, activa **Mostrar en IMAP** para Todos (Todo el correo).

## Las imágenes de un mensaje no se muestran

catmail no carga nada de internet cuando abres un mensaje: las imágenes remotas pueden indicar al
remitente cuándo y dónde lo leíste. Para verlas, elige **Mostrar imágenes remotas** en el mensaje.

## La ventana está cerrada, pero catmail sigue ejecutándose

Es la opción **Seguir ejecutándose al cerrar la ventana**, activada por defecto: catmail permanece
en la bandeja del sistema o barra de menús para mantener tu correo sincronizado y avisarte de correo
nuevo. Sal desde el menú de la bandeja o con `Ctrl+Q` (`Cmd+Q` en Mac), o desactiva la opción en
**Ajustes › General**.

## La línea de comandos dice que otro catmail ya está usando la carpeta

Solo una instancia de catmail puede abrir tu carpeta de correo a la vez. La aplicación ya está
ejecutándose, posiblemente en segundo plano. Ciérrala primero, o deja que tus scripts usen la
aplicación en ejecución mediante [MCP](/es/guides/ai-agents/). `catmail mcp token` funciona en
cualquier caso.

## Un mensaje en la bandeja de salida dice «Entrega no confirmada»

La conexión se cortó después de que el mensaje llegara a tu servidor de correo pero antes de que el
servidor lo confirmara, por lo que podría haber llegado. catmail nunca vuelve a enviarlo por su
cuenta para que nadie lo reciba dos veces. Compruébalo con algún destinatario y luego elige
**Marcar como enviado**, o **Enviar de nuevo** si no llegó.

## catmail no puede guardar mi contraseña en Linux

catmail guarda las contraseñas en el depósito de claves de tu escritorio mediante el protocolo
Secret Service de Linux. La mayoría de los escritorios incluyen uno. En una instalación mínima,
instala GNOME Keyring o KeePassXC (con su integración de Secret Service activada).

## Windows me muestra una advertencia sobre el instalador

El instalador aún no tiene firma de código, por lo que SmartScreen puede mostrarte una advertencia:
haz clic en **Más información** y luego en **Ejecutar de todas formas**. Consulta
[Instalar en Windows](/es/install/windows/).

## ¿Dónde informo de un problema?

Abre un issue en [GitHub](https://github.com/yangkx1024/cat-mail/issues). El registro,
`logs/catmail.log` en la [carpeta de datos](/es/guides/data-locations/), resulta útil. No contiene
tus mensajes, pero puede incluir tus direcciones de correo, así que revísalo antes de adjuntarlo.
