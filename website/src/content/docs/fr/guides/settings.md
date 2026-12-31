---
title: Paramètres
description: À quoi sert chaque section des paramètres de catmail.
sidebar:
  order: 2
---

Ouvrez les paramètres avec `Ctrl+,` (`Cmd+,` ou **Paramètres…** dans le menu de l'application sur Mac) ou avec l'icône d'engrenage en bas de la barre latérale. Chaque modification prend effet immédiatement dans toutes les fenêtres ouvertes.

## Général

- **Langue** : celle du système, ou anglais, français, chinois simplifié, chinois traditionnel ou japonais.
- **Ouvrir à la connexion** : catmail démarre à l'ouverture de votre session. Si l'option permettant de rester actif après la fermeture de la fenêtre est activée, il démarre en arrière-plan sans ouvrir de fenêtre.
- **Rester actif après la fermeture de la fenêtre** (activé par défaut) : catmail reste dans la zone de notification ou la barre de menus, maintient vos messages synchronisés et envoie ceux de la boîte d'envoi. Quittez-le depuis le menu de la zone de notification ou avec `Ctrl+Q`. Lorsque cette option est désactivée, fermer la dernière fenêtre quitte catmail.
- **Notifier les nouveaux messages** (activé par défaut).
- **Sauvegarde** : **Sauvegarder** enregistre vos comptes, règles, brouillons, modèles et paramètres dans un fichier, et **Restaurer** restaure vos données depuis un fichier de sauvegarde ; voir [Sauvegarder et restaurer](/fr/guides/backup/). **Sauvegarder** vous demande si vous souhaitez inclure les messages téléchargés et les mots de passe. Si vous incluez les mots de passe, la sauvegarde est chiffrée avec une phrase secrète que vous saisissez.

## Apparence

Choisissez **Système**, **Clair** ou **Sombre**, ainsi qu'un thème pour chaque mode. Voir [Thèmes](/fr/guides/themes/).

**Taille du texte** agrandit ou réduit le texte de l'application ; **Par défaut** suit la taille de texte de votre système. `Ctrl++`, `Ctrl+-` et `Ctrl+0` la modifient depuis n'importe quelle fenêtre. Les messages conservent la taille dans laquelle ils ont été rédigés.

## Comptes

- **Ajouter un compte** ouvre le même écran de connexion que lors de la première ouverture de catmail.
- **Supprimer le compte** efface les messages, brouillons et la boîte d'envoi du compte de cet ordinateur, et retire son mot de passe ou sa connexion du trousseau de votre système (Trousseau sur macOS, Gestionnaire d'informations d'identification sur Windows ou trousseau sur Linux). Rien ne change sur le serveur.
- **Changer le mot de passe** (le bouton clé) enregistre un nouveau mot de passe pour un compte qui se connecte avec un mot de passe, ou pour une adresse d'envoi ayant son propre identifiant, après que vous l'avez changé chez votre fournisseur. Il est enregistré dès que le serveur l'accepte.
- **Ajouter une adresse d'envoi** permet à un compte d'envoyer depuis une autre adresse, via le propre serveur SMTP de celle-ci. **Définir par défaut** choisit l'adresse utilisée pour les nouveaux messages. Si vous supprimez une adresse, les brouillons qui l'utilisent seront envoyés depuis votre adresse par défaut.
- **Le serveur enregistre dans Envoyés** : activez cette option pour une adresse d'envoi dont le serveur place déjà une copie des messages envoyés dans Envoyés (comme Gmail), afin que catmail n'en enregistre pas une seconde.

## Lecture

- **Toujours afficher le volet de lecture** (désactivé par défaut) : garde la disposition à trois volets visible même lorsqu'aucun message n'est sélectionné. Lorsque l'option est désactivée, le volet de lecture s'ouvre lorsque vous sélectionnez un message et se ferme lorsque vous annulez la sélection.
- **Grouper les messages par conversation** (activé par défaut) : regroupe les messages d'un fil sur une seule ligne avec le nombre de messages, et applique les actions effectuées sur cette ligne à tous ses messages dans le dossier. Dans le volet de lecture, les messages précédents et suivants de la conversation s'affichent aux côtés du message ouvert.
- **Marquer les messages comme lus à l'ouverture** (activé par défaut).
- **Images distantes** : les messages s'ouvrent sans rien charger depuis Internet. Pour voir les images d'un message, cliquez sur **Afficher les images distantes** dans celui-ci. Les images que vous avez choisi d'afficher sont conservées sur cet ordinateur et s'affichent immédiatement la fois suivante sans être téléchargées de nouveau. **Vider le cache d'images** les supprime.

## Règles

Triez automatiquement les messages entrants, examinez les règles proposées par des agents IA et gérez les expéditeurs bloqués. Voir [Règles et expéditeurs bloqués](/fr/guides/rules/).

## Modèles

Créez, modifiez et supprimez des modèles de messages et des réponses rapides réutilisables, avec un nom, un objet par défaut et un corps de texte. Dès que vous avez au moins un modèle, un menu **Modèles** apparaît dans la fenêtre de rédaction pour insérer le texte à l'emplacement du curseur ; l'objet du modèle ne remplit le champ Objet que s'il est vide, afin que les réponses conservent leur objet. Les modèles sont enregistrés avec vos paramètres et inclus dans les sauvegardes.

## Agents

Permet aux agents IA d'utiliser votre messagerie via MCP. Voir [Agents IA (MCP)](/fr/guides/ai-agents/).

## À propos

Affiche la version installée, le commit de compilation et des liens vers le projet.
