---
title: Primeros pasos
description: Añade tu primera cuenta de correo y familiarízate con catmail.
sidebar:
  order: 1
---

## Añadir una cuenta

La primera vez que abras catmail, elige cómo iniciar sesión:

- **Iniciar sesión con Google** o **Iniciar sesión con Microsoft** abre tu navegador para acceder de forma segura — catmail nunca ve tu contraseña.
- **Iniciar sesión con contraseña** te permite conectar cualquier cuenta de correo con tu dirección, contraseña y servidores de correo (servidor entrante IMAP y saliente SMTP). Para Gmail, iCloud, QQ Mail y NetEase Mail, usa una contraseña de aplicación o código de autorización (consulta abajo).

catmail solo guarda la cuenta después de comprobar que tanto la recepción como el envío funcionan. Si una sesión caduca más adelante, aparecerá **Iniciar sesión de nuevo** en la parte inferior de la barra lateral. Si el servidor deja de aceptar una contraseña, aparecerá **Introducir contraseña**.

:::note
El inicio de sesión con Google está limitado a usuarios de prueba mientras Google revisa catmail. Hasta entonces, puedes conectar Gmail de inmediato con una contraseña de aplicación (ver abajo). Algunas cuentas profesionales de Microsoft 365 pueden requerir la aprobación de un administrador hasta que Microsoft complete la verificación del editor (que verifica la identidad del desarrollador de la aplicación).
:::

## Contraseñas de aplicación para proveedores habituales

Muchos proveedores no aceptan la contraseña habitual de tu cuenta en aplicaciones de correo de terceros. En su lugar, activa el acceso IMAP (para que las aplicaciones de correo puedan sincronizar tus mensajes) y genera una contraseña de aplicación (o código de autorización) para pegarla en el campo de contraseña de catmail.

### Gmail

1. Activa la [verificación en dos pasos de Google](https://myaccount.google.com/signinoptions/two-step-verification) si aún no está habilitada.
2. Abre [Contraseñas de aplicaciones de Google](https://myaccount.google.com/apppasswords), escribe un nombre como `catmail` y haz clic en **Crear**.
3. Copia la contraseña de 16 caracteres (los espacios no importan) y pégala en **Iniciar sesión con contraseña** en catmail:
   - Entrante (IMAP): `imap.gmail.com`, puerto `993`, TLS (cifrado)
   - Saliente (SMTP): `smtp.gmail.com`, puerto `465`, TLS (o puerto `587`, STARTTLS)

Más detalles: [Ayuda de Google — Iniciar sesión con contraseñas de aplicación](https://support.google.com/accounts/answer/185833).

### iCloud Mail

1. Asegúrate de tener activada la autenticación de doble factor en tu cuenta de Apple.
2. Abre [account.apple.com](https://account.apple.com/), ve a **Inicio de sesión y seguridad › Contraseñas específicas de la app** y crea una contraseña llamada `catmail`.
3. Copia la contraseña generada y pégala en **Iniciar sesión con contraseña** en catmail con tu dirección `@icloud.com` (o `@me.com` / `@mac.com`):
   - Entrante (IMAP): `imap.mail.me.com`, puerto `993`, TLS
   - Saliente (SMTP): `smtp.mail.me.com`, puerto `587`, STARTTLS

Más detalles: [Soporte de Apple — Iniciar sesión con contraseñas específicas de la app](https://support.apple.com/102654).

### QQ Mail

1. Inicia sesión en [QQ Mail](https://mail.qq.com/) en tu navegador, abre **Ajustes › Cuenta** (**设置 › 账户**) y baja hasta **POP3/IMAP/SMTP**.
2. Activa **IMAP/SMTP**, completa la verificación de seguridad y copia el código de autorización de 16 caracteres (**授权码**).
3. Pega ese código como contraseña en **Iniciar sesión con contraseña** en catmail:
   - Entrante (IMAP): `imap.qq.com`, puerto `993`, TLS
   - Saliente (SMTP): `smtp.qq.com`, puerto `465`, TLS (o puerto `587`, STARTTLS)

Más detalles: [Centro de ayuda de QQ Mail](https://service.mail.qq.com/).

### NetEase Mail (163 / 126 / yeah.net)

1. Inicia sesión en [163 Mail](https://mail.163.com/) o [126 Mail](https://mail.126.com/) en tu navegador y abre **Ajustes › POP3/SMTP/IMAP** (**设置 › POP3/SMTP/IMAP**).
2. Activa **IMAP/SMTP**, completa la verificación y copia la contraseña de autorización de 16 caracteres (**授权密码**).
3. Pega ese código como contraseña en **Iniciar sesión con contraseña** en catmail (sustituye `163.com` por `126.com` o `yeah.net` si corresponde):
   - Entrante (IMAP): `imap.163.com`, puerto `993`, TLS
   - Saliente (SMTP): `smtp.163.com`, puerto `465`, TLS

Más detalles: [Centro de ayuda de NetEase Mail](https://help.mail.163.com/).

## Cómo moverte por la aplicación

- **Carpetas unificadas**: Puedes añadir tantas cuentas de correo como necesites en **Ajustes › Cuentas**. Cuando tienes más de una cuenta, **Carpetas unificadas** en la parte superior de la barra lateral reúne **Bandeja de entrada**, **Borradores**, **Enviados**, **Archivo**, **Destacados**, **Correo no deseado** y **Papelera** de todas tus cuentas, con carpetas personalizadas y etiquetas de Gmail combinadas bajo **Carpetas** y **Etiquetas**. Pasa el cursor por una carpeta o etiqueta combinada para ver a qué cuentas pertenece. **Todo el correo** e **Importantes** de Gmail permanecen dentro de sus propias cuentas.
- **Conversaciones y lectura**: Los mensajes de un mismo hilo se agrupan por conversación de forma predeterminada. Cada conversación aparece como una sola fila con su número de mensajes, y el lector muestra los mensajes cercanos en secciones rotuladas **Mensajes anteriores** y **Mensajes más recientes** (incluidas tus respuestas en Enviados), plegando el texto citado final detrás de **Mostrar texto citado**. Desactiva la agrupación por conversaciones o activa **Mostrar siempre el panel de lectura** en **Ajustes › Lectura**. La ventana principal recuerda su posición, tamaño y el ancho de la barra lateral y la lista de mensajes al volver a abrirla.
- **Organizar el correo**: Arrastra mensajes desde la lista a una carpeta o etiqueta de Gmail en la barra lateral para moverlos o etiquetarlos (arrastrar un mensaje marcado mueve todos los mensajes marcados a la vez). Marca varios mensajes con `Ctrl+A`, `Ctrl+clic` y `Shift+clic` (`Cmd` en Mac), y haz clic derecho en **Correo no deseado** o **Papelera** en la barra lateral para **Vaciar correo no deseado** o **Vaciar papelera**.
- **Redacción y borradores**: Al redactar, el editor sugiere direcciones de tu correo mientras escribes en **Para**, **Cc** o **Cco** (mostrando primero a las personas a las que ya has escrito), y te permite insertar **Plantillas** reutilizables. **Borradores** también muestra los borradores escritos en otras aplicaciones de correo, que puedes leer, **Editar**, mover o eliminar.

## Ajustes

Cuentas, direcciones de envío, preferencias de lectura, reglas, plantillas, temas y acceso de agentes de IA están en **Ajustes** (`Ctrl+,`, o `Cmd+,` y **Ajustes…** en el menú de la aplicación en Mac).

## Sincronización en segundo plano

Cierra la ventana y catmail seguirá ejecutándose silenciosamente en segundo plano para mantener tu correo al día, mostrando el contador de mensajes sin leer en la bandeja del sistema y en la barra de tareas o el dock (Dock de macOS, barra de tareas de Windows y docks de Linux compatibles). También puedes hacer que se inicie al abrir sesión en tu equipo.
