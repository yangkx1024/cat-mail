---
title: Sauvegarder et restaurer
description: Enregistrez vos comptes, règles, brouillons et paramètres dans un seul fichier, et restaurez-les sur cet ordinateur ou un autre.
sidebar:
  order: 8
---

Une sauvegarde est un fichier unique (`.catmailbackup`) contenant ce qu'aucun serveur de messagerie ne conserve pour vous :

- vos comptes et les adresses depuis lesquelles ils envoient ;
- les règles et les expéditeurs bloqués ;
- les brouillons et la boîte d'envoi, avec leurs pièces jointes ;
- les paramètres (y compris les modèles), les thèmes importés et les jetons MCP.

Par défaut, une sauvegarde ne contient **aucun message**. Vos messages restent sur vos serveurs de messagerie et reviennent lors de la synchronisation, sauf si vous choisissez d'[inclure les messages téléchargés](#inclure-les-messages-téléchargés).

Une sauvegarde ne contient pas non plus de **mots de passe** sauf si vous choisissez d'[inclure les mots de passe](#inclure-les-mots-de-passe). Les jetons de connexion Google et Microsoft ne sont jamais inclus ; ils restent dans votre trousseau système.

Les sauvegardes sans mots de passe ne sont pas chiffrées. Toute personne qui ouvre le fichier peut lire vos brouillons et vos adresses (ainsi que vos messages, s'ils sont inclus) : conservez-le donc dans un endroit privé.

## Sauvegarder

- Dans l'application : **Paramètres › Général › Sauvegarder**, puis choisissez où enregistrer le fichier.
- En ligne de commande : `catmail backup ~/Backups` écrit `catmail-<date>-<time>.catmailbackup` dans ce dossier ; indiquez plutôt un nom de fichier pour le choisir vous-même. Un fichier existant n'est jamais écrasé.

### Inclure les messages téléchargés

Une sauvegarde peut emporter les messages que catmail a téléchargés sur cet ordinateur, afin qu'après une restauration rien n'ait à être retéléchargé et que la recherche fonctionne tout de suite. Le fichier fait alors environ la taille du dossier de données de catmail et prend un certain temps à écrire : catmail affiche la progression pendant l'écriture, et **Annuler** (`Ctrl+C` en ligne de commande) l'arrête sans écrire de fichier.

- Dans l'application : choisissez **Sauvegarder** et activez **Inclure les messages téléchargés** dans la boîte de dialogue.
- En ligne de commande : `catmail backup --full FILE`.

Il s'agit d'une copie de ce qui a été téléchargé, pas d'une archive de vos boîtes aux lettres : les messages que catmail n'avait pas téléchargés n'y figurent pas, et les serveurs restent le lieu où votre courrier est conservé.

### Inclure les mots de passe

Les mots de passe d'application ne sont souvent affichés qu'une seule fois ; une sauvegarde peut donc inclure les mots de passe de vos comptes. Le fichier entier est alors chiffré avec une phrase secrète que vous choisissez :

- Dans l'application : choisissez **Sauvegarder**, activez **Inclure les mots de passe** dans la boîte de dialogue et saisissez deux fois la phrase secrète.
- En ligne de commande : `catmail backup --passwords FILE` demande la phrase secrète deux fois (`--passphrase-stdin` la lit depuis l'entrée standard à la place).

La restauration demande la même phrase secrète, et **une phrase secrète oubliée ne peut pas être récupérée**. Les connexions avec Google ou Microsoft ne sont jamais dans une sauvegarde : vous vous reconnecterez après la restauration. Les sauvegardes chiffrées utilisent le format de chiffrement [age](https://age-encryption.org), vous pouvez donc aussi les ouvrir avec l'outil `age`.

## Restaurer

La restauration remplace tout ce que catmail possède sur cet ordinateur : les comptes avec leurs règles et brouillons, la boîte d'envoi, les paramètres et les messages stockés ici.

- Dans l'application : **Paramètres › Général › Restaurer**, ou **Restaurer une sauvegarde** sur la page de connexion d'une nouvelle installation. catmail affiche la date et les comptes de la sauvegarde, demande confirmation, puis redémarre.
- En ligne de commande : `catmail restore FILE`. La commande demande confirmation avant de remplacer les comptes existants (`--replace` passe la question). `catmail restore --check FILE` lit l'ensemble du fichier et indique son contenu sans rien modifier.
- Une sauvegarde chiffrée demande d'abord sa phrase secrète (en ligne de commande, `--passphrase-stdin` la lit depuis l'entrée standard).
- Une sauvegarde contenant des messages prend un certain temps à lire : catmail affiche la progression pendant la lecture, et une annulation laisse tout dans son état initial.

Si l'application ne parvient plus à ouvrir ses données (endommagées ou créées par une version plus récente de catmail), la fenêtre en explique la raison et propose **Restaurer une sauvegarde** directement ; `catmail restore` fonctionne aussi dans ce cas.

Si les paramètres de la sauvegarde ne peuvent pas être réécrits, catmail vous le signale avant de redémarrer : les comptes, règles et brouillons sont tout de même restaurés, et une nouvelle restauration ultérieure remettra les paramètres en place.

## Après la restauration

- Les messages se téléchargent de nouveau à mesure que les comptes se synchronisent. Si la sauvegarde incluait les messages téléchargés, ils sont présents immédiatement et seuls les plus récents sont téléchargés.
- Les mots de passe présents dans la sauvegarde sont placés dans le trousseau de cet ordinateur : ces comptes ne nécessitent rien de plus.
- Sans eux, sur le même ordinateur, le trousseau contient généralement encore vos mots de passe et aucune action n'est requise. Les mots de passe enregistrés sont liés à l'adresse du serveur pour laquelle ils ont été créés : si l'adresse du serveur a changé, ou si catmail n'a pas pu lire ses données précédentes pour comparer, le mot de passe vous sera demandé à nouveau. Sur un autre ordinateur, chaque compte demande une fois : **Saisir le mot de passe** dans la barre latérale (ou `catmail account password`), et **Se reconnecter** pour un compte connecté avec Google ou Microsoft.
- Les messages qui attendaient dans la boîte d'envoi ne sont pas envoyés automatiquement : l'ordinateur sur lequel la sauvegarde a été faite les a peut-être déjà envoyés depuis. Ils restent dans la boîte d'envoi pour que vous puissiez les renvoyer ou les annuler.
- Une sauvegarde créée par une version plus récente de catmail ne peut pas être restaurée par une version plus ancienne : mettez d'abord catmail à jour.
