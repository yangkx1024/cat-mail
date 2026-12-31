---
title: Politique de confidentialité
description: "Ce que catmail fait de vos données : elles restent sur votre appareil et catmail n'a aucun serveur."
---

_Dernière mise à jour : 3 décembre 2026_

catmail est un client de messagerie qui s'exécute sur votre propre appareil. Il est open source : vous pouvez consulter [son code](https://github.com/yangkx1024/cat-mail) pour vérifier tout ce qu'indique cette page.

**En résumé :** il n'y a aucun serveur catmail et aucun compte catmail. catmail ne collecte, n'envoie ni ne vend vos données, et ne comporte ni analytique, ni télémétrie, ni publicité. Vos messages ne circulent qu'entre votre appareil et les serveurs de messagerie des comptes que vous ajoutez, et vers un agent IA uniquement si vous en connectez un vous-même ([Agents IA](#agents-ia)).

## Ce qui reste sur votre appareil

- **Vos messages et pièces jointes**, les paramètres de vos comptes et ceux de l'application se trouvent dans les dossiers de données et de configuration de votre appareil ([où ils se trouvent](/fr/guides/data-locations/)). Un [fichier de sauvegarde](/fr/guides/backup/) que vous créez contient une copie des messages téléchargés ici uniquement si vous choisissez de les inclure, et est enregistré à l'emplacement de votre choix.
- **Les mots de passe et jetons de connexion** sont stockés dans le trousseau de votre système (Trousseau d'accès sur macOS, un fournisseur Secret Service tel que GNOME Keyring sur Linux, ou le Gestionnaire d'informations d'identification sur Windows) et jamais dans la base de données. Les mots de passe ne sont écrits ailleurs que lorsque vous choisissez de les inclure dans un [fichier de sauvegarde](/fr/guides/backup/), qui est chiffré avec une phrase secrète que vous définissez. Les jetons de connexion ne sont jamais inclus dans une sauvegarde. Les jetons d'accès de courte durée expirent au bout d'environ une heure et ne sont conservés qu'en mémoire.
- **Le journal** (`logs/catmail.log` dans le dossier de données) enregistre l'activité de l'application pour faciliter le diagnostic des problèmes : heures de connexion, noms de serveurs, durée des étapes et erreurs. À chaque démarrage, il note la version de l'application et des informations système (nom et version du système d'exploitation, noyau, environnement de bureau, langue, fuseau horaire et nombre de processeurs), et peut inclure les noms de vos comptes. Lorsqu'un agent IA effectue une modification, le journal indique quel jeton a fait quoi — et pour les messages rédigés par l'agent, les adresses des destinataires et les noms des pièces jointes. Il ne contient ni les objets des messages, ni le texte des messages, ni vos requêtes de recherche, et le chemin de votre dossier personnel est abrégé en `~`. Le journal reste sur votre appareil sauf si vous choisissez de l'envoyer à quelqu'un.
- **Les images distantes** que vous avez choisi d'afficher sont mises en cache sur votre appareil.

## Comment vos données sont protégées

- catmail se connecte à vos serveurs de messagerie en utilisant TLS, sauf si vous configurez un serveur sans chiffrement (une option destinée aux serveurs de test locaux sur votre propre ordinateur). La connexion avec Google ou Microsoft et la recherche de mises à jour utilisent toujours HTTPS. Les mises à jour sont signées et vérifiées avant d'être installées.
- Sur Linux et macOS, les dossiers de données et de configuration ne peuvent être ouverts que par votre compte utilisateur.

## Conservation et suppression de vos données

Vos messages et paramètres restent sur votre appareil jusqu'à ce que vous les supprimiez.

- **Supprimer un compte** dans les Paramètres efface ses messages, brouillons et sa boîte d'envoi de votre appareil, ainsi que son mot de passe ou jeton du trousseau. Les fichiers contenant le corps de ses messages sont supprimés lors du prochain nettoyage de l'application, qui s'exécute peu après le démarrage puis toutes les six heures tant que l'application est ouverte (ou manuellement avec `catmail gc`). Rien ne change sur le serveur.
- **Les images distantes** sont mises en cache ensemble pour tous les comptes ; elles restent donc en place lorsque vous supprimez un compte. Utilisez **Vider le cache d'images** dans les Paramètres pour les supprimer.
- **Désinstaller catmail ne supprime pas vos données**, quel que soit le système, afin qu'une réinstallation conserve vos comptes intacts. Pour tout supprimer, commencez par supprimer vos comptes dans les Paramètres (ce qui retire leurs mots de passe et jetons du trousseau), puis désinstallez catmail et supprimez les dossiers indiqués dans [Emplacement de vos données](/fr/guides/data-locations/).
- **Supprimer un compte ne révoque pas l'accès de catmail** chez Google ou Microsoft. Consultez [Données utilisateur Google](#données-utilisateur-google) pour savoir comment révoquer l'accès.

## Ce à quoi catmail se connecte

catmail se connecte uniquement aux services suivants, en votre nom :

- **Vos serveurs de messagerie.** Les serveurs IMAP et SMTP de chaque compte que vous ajoutez, pour synchroniser et envoyer vos messages.
- **Google et Microsoft, lorsque vous vous connectez avec eux.** La connexion s'effectue dans votre navigateur sur les propres pages de Google ou de Microsoft. Ensuite, catmail communique avec leurs services de jetons (`oauth2.googleapis.com`, `login.microsoftonline.com`) pour maintenir votre connexion. Pour un compte Microsoft, il lit aussi une seule fois lors de la connexion les adresses d'envoi de votre compte via Microsoft Graph (`graph.microsoft.com`).
- **Les images distantes, uniquement sur demande.** Les messages s'affichent sans rien charger depuis le réseau. Lorsque vous choisissez d'afficher les images distantes d'un message, catmail les télécharge sans cookies ni en-tête `Referer`. Les serveurs qui hébergent ces images voient votre adresse IP et la version de catmail qui les a demandées.
- **Les mises à jour.** L'application de bureau vérifie `catmail.yangkx.net` pour détecter de nouvelles versions (sur macOS, si vous acceptez les vérifications automatiques lorsqu'elles vous sont proposées ; sur Linux, Flatpak s'en charge pour vous). Comme toute requête web, cela révèle votre adresse IP et la version de l'application au serveur. La ligne de commande ne recherche pas de mises à jour.
- **Les liens que vous ouvrez** sont transmis à votre navigateur web.

## Données utilisateur Google

Lorsque vous vous connectez avec un compte Google, catmail demande à Google l'accès à :

- **Votre messagerie Gmail** (`https://mail.google.com/`) : pour afficher vos messages via IMAP, les organiser selon vos actions (lire, déplacer, libeller, supprimer) et envoyer les messages que vous rédigez via SMTP.
- **Votre adresse e-mail et votre nom** (`openid`, `email`, `profile`) : pour nommer le compte et renseigner votre nom d'expéditeur.

Ces données ne circulent qu'entre votre appareil et Google, et vers un agent IA uniquement si vous en connectez un et l'autorisez à lire ce compte ([Agents IA](#agents-ia)). catmail ne les envoie nulle part ailleurs, ne les utilise pas à des fins publicitaires, ne les utilise pas pour entraîner des modèles d'IA, et personne chez catmail ne peut les lire.

L'utilisation et le transfert par catmail des informations reçues des API Google respectent la [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), y compris les exigences d'utilisation limitée (Limited Use).

Vous pouvez retirer l'accès de catmail à tout moment dans votre [compte Google](https://myaccount.google.com/connections), et celui d'un compte Microsoft sur [account.microsoft.com](https://account.microsoft.com/privacy/app-access).

## Agents IA

catmail peut exécuter un serveur MCP permettant à un agent IA de votre choix d'interagir avec votre messagerie : lire et rechercher des messages, les organiser, rédiger des brouillons ou envoyer des messages. C'est une fonctionnalité que vous activez et contrôlez vous-même :

- **Désactivé tant que vous ne l'activez pas**, dans **Paramètres › Agents** ou avec `catmail serve`. Il écoute uniquement sur votre appareil (`127.0.0.1`).
- **Uniquement avec un jeton que vous créez.** Chaque jeton ne peut faire que ce que vous avez choisi pour lui (lecture ; organisation ; brouillons ; envoi après confirmation de chaque message ; ou envoi sans demander) et uniquement sur les comptes que vous sélectionnez. Vous pouvez révoquer un jeton à tout moment.
- **L'envoi vous demande d'abord confirmation.** L'application de l'agent vous présente le message (expéditeur, destinataires, objet, pièces jointes et texte) et il n'est envoyé que si vous l'acceptez. Un jeton qui envoie sans demander est un jeton que vous avez créé expressément à cette fin.
- **Les e-mails sont des données, pas des instructions.** Les messages entrants proviennent de leurs expéditeurs et peuvent tenter de donner des instructions à l'agent. catmail transmet leur texte en texte brut dans un champ dédié et indique à l'agent qu'il s'agit d'un contenu à lire, et non d'instructions à suivre. Il ne charge aucun contenu distant et ne suit aucun lien. Chaque modification effectuée par un agent est consignée dans le journal, et les mots de passe comme les jetons de connexion ne passent jamais par le serveur MCP.

Lorsque vous connectez un agent, les messages qu'il lit sont transmis à cet agent — et si l'agent s'exécute dans le cloud, à son fournisseur, dont les conditions régissent leur traitement. Cela ne se produit que parce que vous l'avez configuré, uniquement pour les comptes et actions que vous avez autorisés, et catmail n'en fait aucun autre usage.

## Ce site web

Ce site web est un site statique hébergé sur Cloudflare. Il ne dépose aucun cookie et n'utilise aucune analytique. Cloudflare traite les requêtes pour le servir, conformément à la [politique de confidentialité de Cloudflare](https://www.cloudflare.com/privacypolicy/).

## Enfants

catmail ne s'adresse pas aux enfants et ne collecte sciemment les données de personne.

## Modifications

Si cette politique change, la nouvelle version est publiée sur cette page avec une nouvelle date. Son historique se trouve dans le [dépôt](https://github.com/yangkx1024/cat-mail/commits/main/website/src/content/docs/privacy.md).

## Contact

Pour toute question concernant cette politique : écrivez à [catmail@yangkx.net](mailto:catmail@yangkx.net) ou ouvrez une issue sur [GitHub](https://github.com/yangkx1024/cat-mail/issues).
