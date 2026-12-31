---
title: Installer sur macOS
description: Installez catmail sur un Mac Apple Silicon.
sidebar:
  label: macOS
---

Nécessite un Mac Apple Silicon sous macOS 12 ou ultérieur (l'ouverture à la connexion nécessite macOS 13 ou ultérieur).

## Application de bureau

1. Téléchargez `catmail-<version>-aarch64.dmg` depuis [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest). L'image disque est signée et notariée par Apple.
2. Ouvrez le fichier et glissez **catmail** dans **Applications**.

### Mises à jour

Lors du deuxième lancement, catmail vous demande s'il doit rechercher automatiquement les mises à jour. Lorsqu'une nouvelle version est prête, il affiche les notes de version et ne l'installe qu'après votre confirmation. Vous pouvez aussi vérifier à tout moment depuis le menu de l'application.

## Ligne de commande

Téléchargez `catmail-<version>-aarch64-macos.tar.gz` et placez `catmail` dans votre `PATH`.

## Mots de passe

Les mots de passe et jetons de connexion sont stockés dans votre trousseau de session macOS.

## Désinstaller

Quittez catmail et déplacez-le d'**Applications** vers la Corbeille. Pour supprimer aussi vos messages locaux et vos paramètres, supprimez `~/Library/Application Support/net.yangkx.catmail`, puis supprimez les entrées `catmail` dans Trousseau d'accès afin d'effacer les mots de passe enregistrés.
