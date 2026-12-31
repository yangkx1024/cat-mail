---
title: Règles et expéditeurs bloqués
description: Triez automatiquement vos messages entrants avec des règles locales, bloquez les expéditeurs indésirables et examinez les règles proposées par des agents IA.
sidebar:
  order: 3
---

Les règles trient automatiquement les messages arrivant dans la boîte de réception de chaque compte. Bloquer un expéditeur envoie directement dans Indésirables les messages provenant des adresses ou domaines choisis, sur tous vos comptes. Les deux s'exécutent localement sur votre appareil et synchronisent les changements vers vos serveurs de messagerie. Rien n'est configuré sur le serveur, et les règles ne transfèrent jamais de messages ni ne les suppriment définitivement.

## Créer une règle

Vous pouvez créer une règle de trois façons :

- Ouvrez **Paramètres › Règles** et cliquez sur **Nouvelle règle**.
- Dans la barre d'outils d'un message, choisissez **Filtrer les messages similaires** pour créer une règle à partir de ce message.
- Lors d'une recherche, ouvrez le menu de filtre et choisissez **Créer une règle à partir de la recherche**.

Renseignez au moins une condition — chaque condition remplie doit correspondre :

- **De** et **À** : adresses, noms ou domaines. Séparez les alternatives par des virgules (par exemple `news@example.com, @alerts.example.com`).
- **Objet**, **Contient les mots** et **Ne contient pas** : mots à rechercher ou exclure dans le message, y compris son corps.
- **Contient une pièce jointe**, **Plus grand que** et **Plus petit que** : les tailles acceptent des unités comme `5 MB` ou `500 KB` (un nombre sans unité correspond à des mégaoctets).

Choisissez ensuite l'action à appliquer aux messages correspondants : **Passer la boîte de réception** (archiver), **Marquer comme lu**, **Ajouter un drapeau**, **Déplacer vers** un dossier (sur Gmail, **Ajouter un libellé**), **Déplacer vers Indésirables** ou **Déplacer vers la corbeille**. Chaque règle ne peut envoyer un message qu'à une seule destination (Passer la boîte de réception, un dossier, Indésirables ou Corbeille). Sur Gmail, vous pouvez combiner Passer la boîte de réception avec un libellé.

Pendant l'édition, catmail compte combien de messages de la boîte de réception correspondent et affiche un aperçu des trois plus récents. Cochez **Appliquer aussi aux messages déjà dans la boîte de réception** pour trier immédiatement les messages correspondants.

## Fonctionnement des règles

Les règles appartiennent à un seul compte et s'exécutent de haut en bas dans **Paramètres › Règles**. Utilisez le menu de chaque règle pour **Monter**, **Descendre**, modifier ou supprimer la règle, ou basculez son interrupteur pour la mettre en pause. Vous pouvez aussi faire glisser une règle sur une autre du même compte pour la placer avant ou après.

- Les règles s'exécutent sur les nouveaux messages arrivant dans la boîte de réception lors de la synchronisation, y compris ceux reçus pendant que catmail était fermé. La synchronisation initiale n'exécute jamais les règles afin que vos messages existants ne soient pas déplacés par surprise.
- Lorsque plusieurs règles correspondent au même message, les drapeaux, l'état lu et les libellés Gmail se cumulent ; pour la destination du message, la première règle correspondante l'emporte.
- Un message qu'une règle retire de la boîte de réception ou marque comme lu ne déclenche pas de notification de nouveau message.
- Si un dossier nécessaire à une règle est supprimé, cette règle se met en pause jusqu'à ce que vous la modifiiez pour choisir un autre dossier.

## Expéditeurs bloqués

Bloquez un expéditeur depuis la barre d'outils d'un message (**Bloquer l'expéditeur**), ou ajoutez une adresse (`nom@exemple.com`) ou tout un domaine (`@exemple.com`) dans **Paramètres › Règles** sous **Expéditeurs bloqués**.

- La liste de blocage est partagée par tous les comptes et s'applique avant toutes les règles. Bloquer depuis un message le déplace aussi immédiatement dans Indésirables.
- Les messages bloqués affichent une bannière en haut avec un bouton **Débloquer**. Vous pouvez aussi supprimer des entrées dans **Paramètres › Règles**.

## Règles rédigées par des agents IA

Les agents IA connectés via [MCP](/fr/guides/ai-agents/) disposant de l'accès **Lecture et organisation** ou supérieur peuvent proposer des règles et prévisualiser les messages qui correspondraient. Une proposition ne fait rien tant que vous ne l'avez pas approuvée :

1. Lorsqu'un agent propose une règle, catmail vous avertit et affiche un compteur à côté du bouton des paramètres.
2. Ouvrez **Paramètres › Règles** et consultez **En attente de validation** pour vérifier les conditions, les actions et l'aperçu dans la boîte de réception. Si la proposition modifie une règle existante, catmail met en évidence ce qui change.
3. Cliquez sur **Appliquer** pour activer la règle (et éventuellement trier les messages déjà dans la boîte de réception), ou cliquez sur **Abandonner** pour la rejeter.

## Ligne de commande

Vous pouvez aussi gérer les règles, examiner les propositions et bloquer des expéditeurs depuis le terminal avec `catmail rules`, `catmail block`, `catmail unblock` et `catmail blocked` ; voir [Ligne de commande](/fr/guides/command-line/#règles-et-blocage).
