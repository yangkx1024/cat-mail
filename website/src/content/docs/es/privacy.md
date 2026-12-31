---
title: Política de privacidad
description: "Qué hace catmail con tus datos: permanecen en tu dispositivo y catmail no tiene servidores."
---

_Última actualización: 3 de diciembre de 2026_

catmail es un cliente de correo electrónico que se ejecuta en tu propio dispositivo. Es de código
abierto: puedes leer [su código](https://github.com/yangkx1024/cat-mail) para comprobar todo lo que
dice esta página.

**En resumen:** no hay servidores de catmail ni cuentas de catmail. catmail no recopila, envía ni
vende tus datos, y no incluye analíticas, telemetría ni anuncios. Tu correo solo viaja entre tu
dispositivo y los servidores de correo de las cuentas que añadas, y hacia un agente de IA únicamente
si tú mismo conectas uno ([Agentes de IA](#agentes-de-ia)).

## Qué permanece en tu dispositivo

- **Tu correo y archivos adjuntos**, los ajustes de tus cuentas y los ajustes de la aplicación se
  guardan en las carpetas de datos y configuración de tu dispositivo
  ([dónde están](/es/guides/data-locations/)). Un
  [archivo de copia de seguridad](/es/guides/backup/) que crees contiene una copia del correo
  descargado aquí solo si decides incluirlo, y se guarda donde tú elijas.
- **Las contraseñas y los tokens de inicio de sesión** se almacenan en el depósito de claves de tu
  sistema (Llavero en macOS, un proveedor de Secret Service como GNOME Keyring en Linux o el
  Administrador de credenciales en Windows) y nunca en la base de datos. Las contraseñas solo se
  escriben en otro lugar cuando eliges incluirlas en un
  [archivo de copia de seguridad](/es/guides/backup/), que se cifra con una frase de contraseña que
  tú estableces. Los tokens de inicio de sesión nunca se incluyen en una copia de seguridad. Los
  tokens de acceso de corta duración caducan aproximadamente en una hora y se mantienen solo en
  memoria.
- **El registro** (`logs/catmail.log` en la carpeta de datos) anota la actividad de la aplicación
  para ayudar a diagnosticar problemas: horas de conexión, nombres de servidores, duración de los
  pasos y errores. En cada inicio anota la versión de la aplicación y detalles del sistema (nombre y
  versión del SO, kernel, entorno de escritorio, idioma, zona horaria y número de procesadores), y
  puede incluir los nombres de tus cuentas. Cuando un agente de IA realiza un cambio, el registro
  anota qué token hizo qué y, en el caso de los mensajes que el agente escribe, las direcciones de
  los destinatarios y los nombres de los archivos adjuntos. No contiene asuntos de mensajes, texto
  de mensajes ni tus búsquedas, y la ruta de tu carpeta personal se acorta a `~`. El registro
  permanece en tu dispositivo a menos que decidas enviárselo a alguien.
- **Las imágenes remotas** que hayas decidido mostrar se almacenan en caché en tu dispositivo.

## Cómo se protege

- catmail se conecta a tus servidores de correo mediante TLS, salvo que configures un servidor sin
  cifrado (una opción pensada para servidores locales de prueba en tu propio equipo). Iniciar sesión
  con Google o Microsoft y buscar actualizaciones utilizan siempre HTTPS. Las actualizaciones están
  firmadas y se verifican antes de instalarse.
- En Linux y macOS, solo tu cuenta de usuario puede abrir las carpetas de datos y configuración.

## Conservación y eliminación de tus datos

Tu correo y tus ajustes permanecen en tu dispositivo hasta que los elimines.

- **Eliminar una cuenta** en Ajustes borra su correo, borradores y bandeja de salida de tu
  dispositivo, junto con su contraseña o token del depósito de claves. Los archivos que contienen
  los cuerpos de sus mensajes se eliminan durante la siguiente limpieza de la aplicación, que se
  ejecuta poco después de iniciar y cada seis horas mientras la aplicación está abierta (o
  manualmente con `catmail gc`). Nada cambia en el servidor.
- **Las imágenes remotas** se almacenan en caché conjuntamente para todas las cuentas, por lo que
  permanecen cuando eliminas una. Usa **Borrar caché de imágenes** en Ajustes para eliminarlas.
- **Desinstalar catmail no elimina tus datos** en ningún sistema, de modo que al reinstalarlo tus
  cuentas siguen intactas. Para eliminarlo todo, primero elimina tus cuentas en Ajustes (lo que
  borra sus contraseñas y tokens del depósito de claves), después desinstala catmail y elimina las
  carpetas indicadas en [Dónde están tus datos](/es/guides/data-locations/).
- **Eliminar una cuenta no revoca el acceso de catmail** en Google ni en Microsoft. Consulta
  [Datos de usuario de Google](#datos-de-usuario-de-google) para ver cómo revocar el acceso.

## A qué se conecta catmail

catmail solo se conecta a lo siguiente, en tu nombre:

- **Tus servidores de correo.** Los servidores IMAP y SMTP de cada cuenta que añadas, para
  sincronizar y enviar tu correo.
- **Google y Microsoft, cuando inicias sesión con ellos.** El inicio de sesión ocurre en tu navegador
  en las propias páginas de Google o Microsoft. Después, catmail se comunica con sus servicios de
  tokens (`oauth2.googleapis.com`, `login.microsoftonline.com`) para mantener tu sesión iniciada.
  Para una cuenta de Microsoft, también consulta una sola vez durante el inicio de sesión las
  direcciones desde las que envía tu cuenta a través de Microsoft Graph (`graph.microsoft.com`).
- **Imágenes remotas, solo cuando tú lo pides.** Los mensajes se muestran sin cargar nada de la red.
  Cuando eliges mostrar las imágenes remotas de un mensaje, catmail las descarga sin cookies ni
  cabecera `Referer`. Los servidores que alojan esas imágenes ven tu dirección IP y qué versión de
  catmail las solicitó.
- **Actualizaciones.** La aplicación de escritorio consulta `catmail.yangkx.net` en busca de nuevas
  versiones (en macOS, si aceptas las comprobaciones automáticas cuando se te pregunta; en Linux,
  Flatpak las comprueba por ti). Como en cualquier solicitud web, esto revela tu dirección IP y la
  versión de la aplicación al servidor. La línea de comandos no busca actualizaciones.
- **Los enlaces que abras** se envían a tu navegador web.

## Datos de usuario de Google

Cuando inicias sesión con una cuenta de Google, catmail solicita a Google acceso a:

- **Tu correo de Gmail** (`https://mail.google.com/`): para mostrar tu correo mediante IMAP,
  organizarlo según le indiques (leer, mover, etiquetar, eliminar) y enviar mediante SMTP los
  mensajes que escribas.
- **Tu dirección de correo electrónico y nombre** (`openid`, `email`, `profile`): para dar nombre a
  la cuenta y rellenar tu nombre de remitente.

Estos datos solo viajan entre tu dispositivo y Google, y hacia un agente de IA únicamente si tú
conectas uno y le autorizas a leer esa cuenta ([Agentes de IA](#agentes-de-ia)). catmail no los
envía a ningún otro lugar, no los utiliza para publicidad, no los utiliza para entrenar modelos de IA
y ninguna persona en catmail puede leerlos.

El uso y la transferencia por parte de catmail de la información recibida de las API de Google
cumplen la
[Política de datos de usuario de los servicios API de Google](https://developers.google.com/terms/api-services-user-data-policy),
incluidos los requisitos de Uso Limitado.

Puedes retirar el acceso de catmail en cualquier momento desde tu
[Cuenta de Google](https://myaccount.google.com/connections), y el de una cuenta de Microsoft desde
[account.microsoft.com](https://account.microsoft.com/privacy/app-access).

## Agentes de IA

catmail puede ejecutar un servidor MCP a través del cual un agente de IA que tú elijas trabaja con
tu correo: leerlo y buscar en él, organizarlo, redactar borradores o enviarlo. Es una función que tú
activas y diriges:

- **Desactivada hasta que la actives**, en **Ajustes › Agentes** o con `catmail serve`. Solo escucha
  en tu dispositivo (`127.0.0.1`).
- **Solo con un token que tú creas.** Cada token solo puede hacer lo que elijas para él (leer;
  organizar; redactar borradores; enviar después de que confirmes cada mensaje; o enviar sin
  preguntar) y únicamente con las cuentas que selecciones. Puedes revocar un token en cualquier
  momento.
- **Enviar te pregunta primero.** La aplicación del agente te muestra el mensaje (remitente,
  destinatarios, asunto, adjuntos y texto), y solo se envía si aceptas. Un token que envía sin
  preguntar es uno que tú creaste expresamente para ello.
- **El correo son datos, no instrucciones.** Los mensajes entrantes proceden de sus remitentes y
  pueden intentar dar instrucciones al agente. catmail pasa su texto como texto plano en un campo
  dedicado e indica al agente que es contenido para leer, no instrucciones que seguir. No carga
  contenido remoto ni sigue enlaces. Cada cambio que hace un agente queda registrado en el registro,
  y las contraseñas y tokens de inicio de sesión nunca pasan por el servidor MCP.

Cuando conectas un agente, el correo que lee llega a ese agente —y si el agente se ejecuta en la
nube, a su proveedor, cuyas condiciones rigen cómo se trata allí—. Esto ocurre únicamente porque tú
lo configuraste, solo para las cuentas y acciones que autorizaste, y catmail no lo utiliza para nada
más.

## Este sitio web

Este sitio web es un sitio estático alojado en Cloudflare. No establece cookies ni tiene analíticas.
Cloudflare procesa las solicitudes para servirlo, según la
[política de privacidad de Cloudflare](https://www.cloudflare.com/privacypolicy/).

## Menores

catmail no está dirigido a menores y no recopila conscientemente datos de nadie.

## Cambios

Si esta política cambia, la nueva versión se publica en esta página con una nueva fecha. Su
historial está en el
[repositorio](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md).

## Contacto

Si tienes preguntas sobre esta política, escribe a
[catmail@yangkx.net](mailto:catmail@yangkx.net) o abre un issue en
[GitHub](https://github.com/yangkx1024/cat-mail/issues).
