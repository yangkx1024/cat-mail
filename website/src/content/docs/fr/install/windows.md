---
title: Installer sur Windows
description: Installez catmail sur Windows 10 ou 11 (x64 ou ARM64).
sidebar:
  label: Windows
---

Fonctionne sur Windows 10 et 11, sur PC x64 et ARM64.

## Application de bureau

1. Téléchargez l'installeur depuis [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) : `catmail-<version>-x86_64-setup.exe` pour la plupart des PC, ou `catmail-<version>-aarch64-setup.exe` pour ARM64.
2. Exécutez-le. catmail s'installe uniquement pour votre utilisateur, sans demande d'élévation administrateur. Si WebView2 (le composant web de Microsoft utilisé pour afficher le corps des messages) manque sous Windows 10, l'installeur l'ajoute pour vous.

Comme l'installeur n'est pas encore signé numériquement (avec un certificat de développeur Windows), Windows SmartScreen peut afficher un avertissement : cliquez sur **Informations complémentaires**, puis sur **Exécuter quand même**.

### Mises à jour

Lorsqu'une nouvelle version est disponible, catmail vous avertit. Cliquez sur **Installer la mise à jour** pour la télécharger, puis sur **Redémarrer pour mettre à jour**.

## Ligne de commande

Téléchargez `catmail-<version>-<arch>-windows.zip` et placez `catmail.exe` dans votre `PATH`.

## Mots de passe

Les mots de passe et jetons de connexion sont stockés dans le Gestionnaire d'informations d'identification Windows.

## Désinstaller

Désinstallez catmail depuis **Paramètres › Applications › Applications installées**. Vos messages, paramètres et mots de passe restent intacts ; les fichiers locaux se trouvent dans `%APPDATA%\yangkx\catmail`.
