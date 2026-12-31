---
title: Ligne de commande
description: Lisez, rédigez et organisez vos e-mails depuis le terminal avec la commande catmail.
sidebar:
  order: 6
---

`catmail` fait dans un terminal tout ce que fait l'application : ajouter des comptes, synchroniser, lire, rechercher, écrire et organiser vos messages. La commande est incluse dans le Flatpak (`flatpak run --command=catmail net.yangkx.catmail`) et disponible en téléchargement autonome pour chaque système ; voir [Télécharger](/fr/download/).

Exécutez `catmail --help` ou `catmail <commande> --help` pour afficher toutes les options. Les messages sont identifiés par l'ID affiché par `catmail ls`. Si vous avez plusieurs comptes, passez `-a <adresse>` pour en sélectionner un lorsqu'une commande le demande.

## Comptes

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

Avec un mot de passe, `account add` vous le demande ou le lit sur la première ligne de l'entrée standard avec `--password-stdin`. Les serveurs utilisent TLS sur les ports 993 et 465 par défaut, sauf indication contraire (`--imap-security`, `--smtp-security`, `--imap-port`, `--smtp-port`). Le compte n'est enregistré qu'une fois la connexion acceptée par les serveurs. Après avoir changé votre mot de passe chez votre fournisseur, `catmail account password <account>` enregistre le nouveau.

`--oauth google` ou `--oauth microsoft` ouvre votre navigateur pour vous connecter. Si la machine n'a pas de navigateur (par exemple un serveur distant), ouvrez l'URL affichée dans un navigateur sur un autre appareil, terminez la connexion et collez l'URL de redirection finale dans le terminal. Lorsqu'une connexion expire, `catmail account reauth <account>` permet de vous reconnecter.

`catmail identity add` ajoute une autre adresse d'envoi, et `catmail identity password <id>` définit un nouveau mot de passe ou une clé API SMTP pour celle-ci ; `catmail identity --help` liste les autres sous-commandes.

## Synchroniser et lire

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:alex "rapport trimestriel"
```

- `sync` récupère une fois les dossiers et la liste des messages. `watch` maintient tous les comptes synchronisés jusqu'à ce que vous appuyiez sur `Ctrl+C`.
- `ls` sans dossier liste les dossiers. Dans une liste de messages, `*` indique un message non lu, `!` un drapeau et `@` des pièces jointes. `--only` accepte `unread`, `read`, `flagged` ou `unflagged`, y compris avec `search`.
- `read` télécharge le message si nécessaire et affiche son texte. Lire un message ne le marque pas comme lu ; exécutez `catmail mark 42 --read` pour le faire. `--save` enregistre les pièces jointes dans un dossier.
- `search` recherche dans les objets, les adresses et le texte téléchargé des messages. Tous les mots doivent correspondre ; `from:`, `to:` et `subject:` ciblent un seul champ. Les textes chinois, japonais et coréens prennent en charge la recherche de sous-chaînes. `--server` interroge aussi les serveurs pour les messages dont le texte n'a pas encore été téléchargé.

## Écrire et envoyer

```sh
catmail compose --to sam@example.com -s "Rapport hebdomadaire" --body-file report.txt --attach report.pdf
catmail reply 42 --all --body "Merci !"
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`, `reply` et `forward` enregistrent un brouillon pour vous permettre de le relire d'abord ; ajoutez `--send` pour envoyer immédiatement. `--body-file -` lit le texte depuis l'entrée standard.

Tout ce que vous envoyez passe par la boîte d'envoi. `catmail outbox` liste ce qui n'est pas encore parti. Si la connexion coupe juste au moment où un message est remis au serveur, catmail ne peut pas savoir s'il est arrivé et ne le renvoie jamais automatiquement : vérifiez auprès d'un destinataire, puis utilisez `catmail outbox mark-sent` ou `catmail outbox retry`.

## Organiser

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` déplace les messages vers la Corbeille ; `--permanent` les supprime définitivement. `label` est destiné à Gmail.

Les modifications sont effectuées d'abord sur votre ordinateur puis envoyées au serveur juste après. Si le serveur est inaccessible, elles attendent : `catmail ops` les liste, et `catmail sync` ou `catmail ops flush` les envoie.

## Règles et blocage

```sh
catmail rules list
catmail rules preview --from newsletters@example.com --larger 5M
catmail rules add --from newsletters@example.com --archive --read --apply-to-inbox
catmail rules drafts
catmail rules apply 3
catmail block spam@example.com
catmail block @spam-domain.example
catmail blocked
```

`catmail rules` gère les règles locales de chaque compte (`list`, `add`, `edit`, `mv`, `enable`, `disable`, `rm`, `run`, `preview`) et examine les règles proposées par des agents IA (`drafts`, `apply`, `discard`). `catmail block`, `unblock` et `blocked` gèrent la liste de blocage partagée par tous les comptes ; voir [Règles et expéditeurs bloqués](/fr/guides/rules/).

## Sauvegarder et restaurer

```sh
catmail backup ~/Backups                 # écrit catmail-<date>-<time>.catmailbackup dans ce dossier
catmail backup --full ~/Backups          # inclut aussi les messages téléchargés ici
catmail backup --passwords ~/Backups     # inclut les mots de passe, chiffrés avec une phrase secrète demandée
catmail restore --check FILE             # lit tout le fichier et indique son contenu
catmail restore FILE                     # remplace les données de cet ordinateur ; --replace ne demande pas confirmation
```

Une sauvegarde contient vos comptes, règles, brouillons, boîte d'envoi et paramètres, les messages uniquement avec `--full`, et les mots de passe uniquement avec `--passwords` (la restauration demande alors la phrase secrète ; `--passphrase-stdin` la lit depuis l'entrée standard) ; voir [Sauvegarder et restaurer](/fr/guides/backup/). Après une restauration sur un autre ordinateur, `catmail sync` indique quels comptes nécessitent `catmail account password` ou `catmail account reauth`.

## Scripts

Ajoutez `--json` à n'importe quelle commande pour obtenir une sortie exploitable par un programme. Le code de sortie indique le résultat :

| Code | Signification |
|---|---|
| `0` | Terminé |
| `1` | Échec |
| `2` | Mauvaise utilisation |
| `3` | Mis en file localement ; exécutez `catmail sync`, `ops flush` ou `outbox flush` pour terminer |
| `4` | Un message a peut-être été remis ou non : consultez `catmail outbox` |

## Pendant que l'application est ouverte

Un seul processus `catmail` peut accéder à vos données de messagerie à la fois. Tant que l'application est en cours d'exécution (même en arrière-plan), la ligne de commande ne peut pas ouvrir le même dossier de données et renvoie une erreur. Quittez d'abord l'application, ou laissez vos scripts et agents IA s'y connecter via [MCP](/fr/guides/ai-agents/). Sur une machine sans l'application de bureau, exécutez `catmail watch` pour garder les messages synchronisés, ou `catmail serve` pour synchroniser et servir MCP.

`--data-dir` et `--config-dir` (ou `CATMAIL_DATA_DIR` et `CATMAIL_CONFIG_DIR`) permettent d'indiquer d'autres dossiers à la ligne de commande ; voir [Emplacement de vos données](/fr/guides/data-locations/).
