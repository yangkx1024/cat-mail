---
title: Questions fréquentes
description: Réponses aux questions courantes sur catmail.
sidebar:
  order: 10
---

## catmail est-il construit avec Electron ?

Non. catmail est écrit en Rust avec la boîte à outils d'interface native de chaque système (GTK 4 sur Linux, AppKit sur macOS et Win32 sur Windows). Le corps des messages est affiché dans la WebView du système (`WebKitGTK`, `WKWebView` ou `WebView2`), sans embarquer Chromium.

## Quels fournisseurs de messagerie catmail prend-il en charge ?

catmail fonctionne avec n'importe quel serveur IMAP et SMTP standard. Google (Gmail et Google Workspace) et Microsoft (Outlook.com et Microsoft 365) prennent en charge la connexion OAuth 2.0 dans le navigateur, les libellés Gmail sont préservés nativement, et des fournisseurs comme iCloud Mail, QQ Mail et NetEase Mail se connectent avec un mot de passe d'application ; voir [Premiers pas](/fr/guides/getting-started/).

## Puis-je utiliser catmail avec des agents IA comme Claude Code, Codex ou Cursor ?

Oui. catmail intègre un serveur Model Context Protocol (MCP) local qui écoute uniquement sur `127.0.0.1` et est désactivé par défaut, ce qui vous permet de connecter vos comptes IMAP/SMTP, Gmail ou Outlook classiques à des agents IA sans changer de fournisseur ni envoyer vos identifiants sur un service cloud. Chaque agent reçoit son propre jeton limité aux comptes choisis et à l'un des cinq niveaux de permission, de la lecture seule jusqu'à l'envoi, avec confirmation avant envoi par défaut ; voir [Agents IA (MCP)](/fr/guides/ai-agents/).

## catmail fonctionne-t-il hors ligne et prend-il en charge la recherche plein texte CJK ?

Oui. Tous les messages synchronisés sont stockés localement dans SQLite : vous pouvez lire, rechercher et organiser vos messages sans connexion Internet, y compris avec la recherche plein texte en anglais, chinois, japonais et coréen. Les modifications effectuées hors ligne sont mises en file localement et synchronisées dès que vous vous reconnectez.

## catmail prend-il en charge la vue par conversation, les dossiers unifiés et une disposition à trois volets ?

Oui. Les messages d'un fil sont groupés par conversation par défaut (option désactivable dans **Paramètres › Lecture**), avec les messages précédents et suivants affichés dans le volet de lecture et le texte cité de fin replié automatiquement. Lorsque vous ajoutez plusieurs comptes, **Dossiers unifiés** regroupe leurs dossiers et libellés en haut de la barre latérale. Le volet de lecture est repliable par défaut, ou vous pouvez activer **Toujours afficher le volet de lecture** dans **Paramètres › Lecture** pour conserver une disposition permanente à trois volets ; la fenêtre mémorise sa taille, sa position et la largeur des volets.

## catmail inclut-il un agenda, un gestionnaire de contacts ou le chiffrement PGP ?

Non. catmail se concentre sur une messagerie rapide et locale avec une application de bureau, une [interface en ligne de commande](/fr/guides/command-line/) et une [prise en charge MCP locale](/fr/guides/ai-agents/). Il n'inclut pas d'agenda, de lecteur RSS ni de chiffrement PGP/S/MIME.

## Mes messages passent-ils par un serveur catmail ?

Non. catmail n'a aucun serveur : il communique directement avec votre fournisseur de messagerie et conserve vos messages, paramètres et journaux [sur votre appareil](/fr/guides/data-locations/). La [politique de confidentialité](/fr/privacy/) énumère tout ce à quoi il se connecte.

## La connexion avec Google ne fonctionne pas chez moi

Pendant que Google examine catmail, la connexion avec Google ne fonctionne que pour les utilisateurs de test. En attendant, ajoutez Gmail avec un mot de passe d'application : voir [Premiers pas](/fr/guides/getting-started/#gmail).

## Mes libellés Gmail s'affichent comme des dossiers

catmail affiche les libellés Gmail sous **Libellés** lorsque Gmail autorise IMAP à voir Tous les messages. Si ce n'est pas le cas, la barre latérale vous l'indique et les libellés apparaissent comme des dossiers. Dans les paramètres de Gmail, sous **Libellés**, activez **Afficher en IMAP** pour Tous les messages.

## Les images d'un message ne s'affichent pas

catmail ne charge rien depuis Internet lorsque vous ouvrez un message : les images distantes peuvent indiquer à l'expéditeur quand et où vous l'avez lu. Pour les voir, cliquez sur **Afficher les images distantes** dans le message.

## La fenêtre est fermée, mais catmail tourne encore

C'est l'option **Rester actif après la fermeture de la fenêtre**, activée par défaut : catmail reste dans la zone de notification ou la barre de menus pour garder vos messages synchronisés et vous prévenir des nouveaux messages. Quittez-le depuis le menu de la zone de notification ou avec `Ctrl+Q` (`Cmd+Q` sur Mac), ou désactivez l'option dans **Paramètres › Général**.

## La ligne de commande indique qu'une autre instance de catmail utilise déjà le dossier

Une seule instance de catmail peut ouvrir votre dossier de messagerie à la fois. L'application est déjà en cours d'exécution, peut-être en arrière-plan. Quittez-la d'abord, ou laissez vos scripts utiliser l'application ouverte via [MCP](/fr/guides/ai-agents/). `catmail mcp token` fonctionne dans tous les cas.

## Un message dans la boîte d'envoi indique « Remise non confirmée »

La connexion s'est interrompue après que le message a atteint votre serveur de messagerie, mais avant que celui-ci ne le confirme : il est donc peut-être bien arrivé. catmail ne le renvoie jamais automatiquement pour éviter que quelqu'un ne le reçoive deux fois. Vérifiez auprès d'un destinataire, puis choisissez **Marquer comme envoyé**, ou **Renvoyer** s'il n'est pas arrivé.

## catmail ne parvient pas à enregistrer mon mot de passe sur Linux

catmail conserve les mots de passe dans le trousseau de votre bureau à l'aide du protocole Secret Service de Linux. La plupart des environnements de bureau en incluent un. Sur une installation minimale, installez GNOME Keyring ou KeePassXC (avec son intégration Secret Service activée).

## Windows affiche un avertissement sur l'installeur

L'installeur n'est pas encore signé numériquement, c'est pourquoi SmartScreen peut afficher un avertissement : cliquez sur **Informations complémentaires**, puis sur **Exécuter quand même**. Voir [Installer sur Windows](/fr/install/windows/).

## Où signaler un problème ?

Ouvrez une issue sur [GitHub](https://github.com/yangkx1024/cat-mail/issues). Le journal, `logs/catmail.log` dans le [dossier de données](/fr/guides/data-locations/), aide au diagnostic. Il ne contient pas vos messages, mais il peut contenir vos adresses e-mail : relisez-le avant de le joindre.
