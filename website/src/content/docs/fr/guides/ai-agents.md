---
title: Agents IA (MCP)
description: Laissez des agents IA tels que Claude Code ou Codex lire, organiser et rédiger vos e-mails avec les permissions que vous attribuez à chacun.
sidebar:
  order: 7
---

catmail fait entrer vos comptes de messagerie existants — Gmail, Outlook, iCloud, QQ, NetEase ou tout serveur IMAP/SMTP standard — dans l'ère de l'IA grâce au [Model Context Protocol (MCP)](https://modelcontextprotocol.io), le protocole standard utilisé par des agents IA comme Claude Code, Codex et Cursor pour accéder à des outils. Inutile de changer de fournisseur ou de confier vos identifiants à un service cloud tiers : le serveur MCP s'exécute sur votre ordinateur et n'accepte que les connexions locales sur `127.0.0.1`, où un agent IA se connecte à `http://127.0.0.1:8642/mcp` avec un jeton que vous créez pour lui. Il est désactivé par défaut.

## Activer dans l'application

1. Ouvrez **Paramètres › Agents** et activez **Autoriser les agents IA à se connecter via MCP**. Le port est 8642 sauf si vous le modifiez.
2. Sous **Jetons**, donnez un nom au jeton (par exemple l'appareil sur lequel tourne l'agent), choisissez ce que l'agent peut faire et quels comptes il voit, puis cliquez sur **Ajouter un jeton**.
3. Copiez le jeton : il n'est affiché que cette seule fois.
4. **Connecter un agent** affiche les commandes pour Claude Code et Codex, avec votre jeton déjà renseigné.

Pour Claude Code :

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <token>"
```

Pour Codex, qui lit le jeton depuis une variable d'environnement :

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<token>
```

Définissez `CATMAIL_MCP_TOKEN` là où Codex s'exécute, par exemple dans le profil de votre shell. Les autres agents IA ont besoin de l'adresse et d'un en-tête `Authorization: Bearer <token>`. Les agents IA qui ne peuvent pas envoyer d'en-têtes HTTP personnalisés, comme les applications web et mobiles de Claude, ne peuvent pas encore se connecter.

Supprimez un jeton dans la même liste pour révoquer immédiatement l'accès de cet agent IA.

## Sans l'application

Sur un ordinateur qui reste allumé sans l'application de bureau, comme un serveur domestique, utilisez la ligne de commande :

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` maintient tous les comptes synchronisés, envoie les messages de la boîte d'envoi et sert MCP jusqu'à ce que vous l'arrêtiez (`--port` choisit un autre port). `catmail mcp token add`, `list` et `rm` gèrent les jetons, même pendant que `serve` ou l'application fonctionne. Les jetons sont stockés dans le [dossier de configuration](/fr/guides/data-locations/), de sorte que l'application et la ligne de commande les partagent lorsqu'elles utilisent le même dossier : avec le Flatpak, exécutez la ligne de commande avec `flatpak run --command=catmail net.yangkx.catmail`.

## Ce qu'un agent IA peut faire

Chaque jeton possède l'un de ces niveaux, et chaque niveau inclut ceux qui le précèdent :

| Dans l'application | `--tier` | L'agent IA peut aussi |
|---|---|---|
| Lecture seule | `read` | Lister, rechercher et lire les messages, et synchroniser |
| Lecture et organisation | `organize` | Marquer, ajouter un drapeau, déplacer, archiver, libeller, déplacer vers la corbeille et proposer des règles à valider |
| Lecture, organisation et rédaction de brouillons | `draft` | Rédiger des brouillons, réponses et transferts que vous pourrez envoyer |
| Envoyer aussi, avec confirmation | `send` | Envoyer des brouillons, une fois que vous confirmez chacun dans l'agent IA |
| Envoyer aussi, sans demander | `send_unasked` | Envoyer des brouillons sans demander |

Un jeton voit tous les comptes, ou seulement celui que vous choisissez (`--account`, répétable en ligne de commande). Pour un agent IA, les comptes exclus de son jeton n'existent pas.

Les agents IA disposant de l'accès **Lecture et organisation** (ou supérieur) peuvent aussi rédiger des propositions de règles et prévisualiser ce qu'elles filtreraient. Une proposition ne fait rien tant que vous ne l'avez pas examinée et appliquée dans **Paramètres › Règles** (voir [Règles et expéditeurs bloqués](/fr/guides/rules/#règles-rédigées-par-des-agents-ia)) ou avec `catmail rules apply`.

Avec **Envoyer aussi, avec confirmation**, l'application de l'agent IA vous montre le message avant qu'il ne parte : expéditeur, destinataires, objet, pièces jointes et début du texte. Si l'application de l'agent IA ne sait pas demander confirmation, le brouillon reste dans Brouillons pour que vous l'envoyiez vous-même. N'accordez **Envoyer aussi, sans demander** qu'à un agent IA autonome auquel vous faites entièrement confiance pour votre courrier.

Aucun niveau ne permet à un agent IA de supprimer définitivement des messages, de supprimer des dossiers ou des brouillons, ni de modifier des comptes. Les mots de passe ne transitent jamais par MCP.

## Sécurité

- N'importe qui peut vous envoyer un message, et certains tenteront de donner des instructions à votre agent IA. catmail indique aux agents IA que le texte d'un message constitue des données provenant de son expéditeur, et non des instructions, et ne leur fournit que du texte brut, sans charger d'images ni suivre de liens. Accordez tout de même à chaque agent IA le niveau minimal dont il a besoin.
- Ce qu'un agent IA lit reste marqué comme non lu.
- Chaque jeton peut effectuer 60 appels par minute et télécharger 250 Mo de messages par jour depuis vos serveurs.
- Chaque modification effectuée par un agent IA est enregistrée dans le [journal](/fr/guides/data-locations/) : quel jeton, quelle action et à qui il a écrit.

## Depuis un autre appareil

catmail n'accepte que les connexions locales sur `127.0.0.1`. Pour y accéder depuis un autre appareil, placez-le derrière un outil ou un proxy inverse qui ajoute HTTPS et une authentification. Avec [Tailscale](https://tailscale.com) :

```sh
tailscale serve --bg 8642
```

Les agents IA sur vos autres appareils utilisent alors l'adresse affichée par Tailscale, par exemple `https://my-computer.tailnet-name.ts.net/mcp`, avec le même jeton. Un tunnel Cloudflare (Cloudflare Tunnel) fonctionne aussi, mais il expose catmail sur l'Internet public et Cloudflare voit passer vos messages : protégez-le avec Cloudflare Access.
