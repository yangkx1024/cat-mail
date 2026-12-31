---
title: Emplacement de vos données
description: Les dossiers où catmail conserve vos messages, paramètres et journaux.
sidebar:
  order: 9
---

catmail conserve tout sur votre appareil, dans deux dossiers :

- **Données** : vos messages, pièces jointes et le journal (`logs/catmail.log`).
- **Configuration** : les paramètres et les jetons MCP.

| Système | Données | Configuration |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux (Flatpak) | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

La ligne de commande peut utiliser d'autres dossiers : `--data-dir` et `--config-dir`, ou les variables d'environnement `CATMAIL_DATA_DIR` et `CATMAIL_CONFIG_DIR`.

Les mots de passe et jetons de connexion ne se trouvent pas dans ces dossiers : ils sont dans le trousseau système.

Pour déplacer catmail vers un autre ordinateur ou conserver une copie de vos comptes, règles et brouillons, ne copiez pas ces dossiers directement ; utilisez plutôt [Sauvegarder et restaurer](/fr/guides/backup/).

Une seule instance de catmail peut utiliser un dossier de données à la fois. Tant que l'application est lancée, même en arrière-plan, la ligne de commande ne peut pas ouvrir le même dossier, à l'exception de `catmail mcp token`.
