---
title: Installer sur Linux
description: Installez catmail sur Linux avec Flatpak ou utilisez la ligne de commande seule.
sidebar:
  label: Linux
---

Fonctionne sur x86_64 et ARM64 (aarch64).

## Application de bureau

Installez avec Flatpak :

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak installe automatiquement le runtime GNOME nécessaire depuis Flathub. Une fois l'installation terminée, ouvrez **catmail** depuis votre lanceur d'applications ou exécutez `flatpak run net.yangkx.catmail`.

Vous pouvez également télécharger `catmail-<version>-<arch>.flatpak` depuis [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest) et l'installer avec `flatpak install --user`. Les deux se mettent à jour de la même façon.

### Mises à jour

catmail se met à jour via `flatpak update` et votre gestionnaire d'applications. Lorsqu'une nouvelle version sort, l'application vous en informe également : cliquez sur **Installer la mise à jour**, puis sur **Redémarrer pour mettre à jour**.

### Ligne de commande dans Flatpak

Le paquet Flatpak inclut déjà la commande `catmail` :

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## Ligne de commande autonome

Téléchargez `catmail-<version>-<arch>-linux.tar.gz` et placez `catmail` dans un dossier de votre `PATH`. Nécessite glibc 2.35 ou plus récent (Ubuntu 22.04 ou ultérieur, ou une autre distribution aussi récente).

## Mots de passe

Les mots de passe et jetons de connexion sont stockés via Secret Service sous Linux (le gestionnaire d'identifiants standard de votre bureau, tel que GNOME Keyring ou KeePassXC). La plupart des bureaux Linux en intègrent déjà un.

## Désinstaller

Supprimez l'application tout en conservant vos messages et paramètres (dans `~/.var/app/net.yangkx.catmail/`) :

```sh
flatpak uninstall --user net.yangkx.catmail
```

Pour supprimer également vos messages et paramètres :

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
