---
title: Premiers pas
description: Ajoutez votre premier compte de messagerie et découvrez catmail.
sidebar:
  order: 1
---

## Ajouter un compte

Lors de la première ouverture de catmail, choisissez votre mode de connexion :

- **Se connecter avec Google** ou **Se connecter avec Microsoft** ouvre votre navigateur pour vous connecter en toute sécurité — catmail ne voit jamais votre mot de passe.
- **Se connecter avec un mot de passe** vous permet de connecter n'importe quel compte de messagerie avec votre adresse, votre mot de passe et vos serveurs de messagerie (serveur entrant IMAP et serveur sortant SMTP). Pour Gmail, iCloud, QQ Mail et NetEase Mail, utilisez un mot de passe d'application ou un code d'autorisation (voir ci-dessous).

catmail n'enregistre le compte qu'après avoir vérifié que la réception et l'envoi fonctionnent tous les deux. Si une connexion expire plus tard, **Se reconnecter** apparaît en bas de la barre latérale. Si le serveur n'accepte plus un mot de passe, **Saisir le mot de passe** apparaît.

:::note
La connexion avec Google est limitée aux utilisateurs de test pendant que Google examine catmail. D'ici là, vous pouvez connecter Gmail immédiatement avec un mot de passe d'application ci-dessous. Certains comptes professionnels Microsoft 365 peuvent nécessiter l'approbation d'un administrateur tant que Microsoft n'a pas terminé la vérification de l'éditeur (vérification de l'identité du développeur de l'application).
:::

## Mots de passe d'application pour les fournisseurs courants

De nombreux fournisseurs n'acceptent pas votre mot de passe de compte habituel dans les applications de messagerie tierces. Activez plutôt l'accès IMAP (pour permettre aux applications tierces de synchroniser votre courrier) et générez un mot de passe d'application (ou un code d'autorisation) à coller dans le champ mot de passe de catmail.

### Gmail

1. Activez la [validation en deux étapes de Google](https://myaccount.google.com/signinoptions/two-step-verification) si ce n'est pas encore fait.
2. Ouvrez [Mots de passe d'application Google](https://myaccount.google.com/apppasswords), saisissez un nom tel que `catmail`, puis cliquez sur **Créer**.
3. Copiez le mot de passe de 16 caractères (les espaces n'ont pas d'importance) et collez-le dans **Se connecter avec un mot de passe** dans catmail :
   - Entrant (IMAP) : `imap.gmail.com`, port `993`, TLS (chiffré)
   - Sortant (SMTP) : `smtp.gmail.com`, port `465`, TLS (ou port `587`, STARTTLS)

Plus de détails : [Aide Google — Se connecter à l'aide de mots de passe d'application](https://support.google.com/accounts/answer/185833).

### iCloud Mail

1. Assurez-vous que l'identification à deux facteurs est activée pour votre compte Apple.
2. Ouvrez [account.apple.com](https://account.apple.com/), accédez à **Connexion et sécurité › Mots de passe pour application**, puis créez un mot de passe nommé `catmail`.
3. Copiez le mot de passe généré et collez-le dans **Se connecter avec un mot de passe** dans catmail avec votre adresse `@icloud.com` (ou `@me.com` / `@mac.com`) :
   - Entrant (IMAP) : `imap.mail.me.com`, port `993`, TLS
   - Sortant (SMTP) : `smtp.mail.me.com`, port `587`, STARTTLS

Plus de détails : [Assistance Apple — Connexion à l'aide de mots de passe pour application](https://support.apple.com/102654).

### QQ Mail

1. Connectez-vous à [QQ Mail](https://mail.qq.com/) dans votre navigateur, ouvrez **Settings › Account** (**设置 › 账户**), puis faites défiler jusqu'à **POP3/IMAP/SMTP**.
2. Activez **IMAP/SMTP**, terminez la vérification de sécurité et copiez le code d'autorisation de 16 caractères (**授权码**).
3. Collez ce code comme mot de passe dans **Se connecter avec un mot de passe** dans catmail :
   - Entrant (IMAP) : `imap.qq.com`, port `993`, TLS
   - Sortant (SMTP) : `smtp.qq.com`, port `465`, TLS (ou port `587`, STARTTLS)

Plus de détails : [Centre d'aide QQ Mail](https://service.mail.qq.com/).

### NetEase Mail (163 / 126 / yeah.net)

1. Connectez-vous à [163 Mail](https://mail.163.com/) ou [126 Mail](https://mail.126.com/) dans votre navigateur et ouvrez **Settings › POP3/SMTP/IMAP** (**设置 › POP3/SMTP/IMAP**).
2. Activez **IMAP/SMTP**, terminez la vérification et copiez le mot de passe d'autorisation de 16 caractères (**授权密码**).
3. Collez ce code comme mot de passe dans **Se connecter avec un mot de passe** dans catmail (remplacez `163.com` par `126.com` ou `yeah.net` si nécessaire) :
   - Entrant (IMAP) : `imap.163.com`, port `993`, TLS
   - Sortant (SMTP) : `smtp.163.com`, port `465`, TLS

Plus de détails : [Centre d'aide NetEase Mail](https://help.mail.163.com/).

## Prendre ses repères

- **Dossiers unifiés** : vous pouvez ajouter autant de comptes de messagerie que nécessaire dans **Paramètres › Comptes**. Dès que vous avez plusieurs comptes, **Dossiers unifiés** en haut de la barre latérale réunit **Boîte de réception**, **Brouillons**, **Envoyés**, **Archives**, **Avec drapeau**, **Indésirables** et **Corbeille** pour tous vos comptes, ainsi que vos dossiers personnalisés fusionnés et vos libellés Gmail sous **Dossiers** et **Libellés**. Survolez un dossier ou un libellé fusionné pour voir à quels comptes il appartient. Les dossiers Gmail **Tous les messages** et **Importants** restent dans leur compte respectif.
- **Conversations et lecture** : les messages d'un même fil sont groupés par conversation par défaut. Chaque conversation apparaît sur une seule ligne avec son nombre de messages, et le volet de lecture affiche les échanges voisins dans les sections **Messages précédents** et **Messages suivants** (y compris vos réponses dans Envoyés) tout en repliant les citations de fin derrière **Afficher le texte cité**. Désactivez le groupement par conversation ou activez **Toujours afficher le volet de lecture** dans **Paramètres › Lecture**. La fenêtre principale mémorise sa position, sa taille ainsi que les largeurs de la barre latérale et de la liste des messages lors de sa réouverture.
- **Organiser vos messages** : glissez des messages depuis la liste sur un dossier ou un libellé Gmail dans la barre latérale pour les déplacer ou les libeller (glisser un message coché déplace tous les messages cochés ensemble). Cochez plusieurs messages avec `Ctrl+A`, `Ctrl+clic` et `Maj+clic` (`Cmd` sur Mac), et faites un clic droit sur **Indésirables** ou **Corbeille** dans la barre latérale pour **Supprimer les indésirables** ou **Vider la corbeille**.
- **Rédaction et brouillons** : la fenêtre de rédaction suggère des adresses issues de vos messages lorsque vous saisissez dans **À**, **Cc** ou **Cci** (en affichant d'abord les personnes à qui vous avez déjà écrit) et vous permet d'insérer des **Modèles** réutilisables. **Brouillons** affiche aussi les brouillons rédigés dans d'autres applications de messagerie, que vous pouvez lire, **Modifier**, déplacer ou supprimer.

## Paramètres

Comptes, adresses d'envoi, préférences de lecture, règles, modèles, thèmes et accès des agents IA se trouvent tous dans **Paramètres** (`Ctrl+,`, ou `Cmd+,` et **Paramètres…** dans le menu de l'application sur Mac).

## Synchronisation en arrière-plan

Fermez la fenêtre et catmail reste discrètement en arrière-plan pour garder vos messages à jour, en affichant votre nombre de messages non lus dans la zone de notification et sur la barre des tâches ou le dock (Dock macOS, barre des tâches Windows et docks Linux compatibles). Vous pouvez également le faire démarrer à l'ouverture de votre session.
