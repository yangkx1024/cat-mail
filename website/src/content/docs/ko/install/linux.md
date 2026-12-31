---
title: Linux에 설치
description: Flatpak으로 Linux에 catmail을 설치하거나 명령줄 도구를 단독으로 사용하세요.
sidebar:
  label: Linux
---

x86_64 및 ARM64(aarch64) 환경을 지원합니다.

## 데스크톱 앱

Flatpak으로 설치하세요.

```sh
flatpak install --user https://catmail.yangkx.net/flatpak/net.yangkx.catmail.flatpakref
```

Flatpak이 필요한 GNOME 런타임을 Flathub에서 자동으로 내려받습니다. 설치가 끝나면 앱 런처에서 **catmail**을 열거나 `flatpak run net.yangkx.catmail`을 실행하세요.

[GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest)에서 `catmail-<version>-<arch>.flatpak` 파일을 직접 내려받아 `flatpak install --user`로 설치할 수도 있습니다. 두 방법 모두 동일한 방식으로 업데이트됩니다.

### 업데이트

catmail은 `flatpak update`와 소프트웨어 센터를 통해 업데이트됩니다. 새 버전이 출시되면 앱에서도 알려 주며, **업데이트 설치**를 클릭한 뒤 **재시작하여 업데이트**를 클릭하면 됩니다.

### Flatpak 내 명령줄 도구

Flatpak 패키지에는 `catmail` 명령어가 이미 포함되어 있습니다.

```sh
flatpak run --command=catmail net.yangkx.catmail --help
```

## 단독 명령줄 도구

`catmail-<version>-<arch>-linux.tar.gz`를 내려받아 `catmail` 실행 파일을 `PATH`에 포함된 경로에 두세요. glibc 2.35 이상(Ubuntu 22.04 이상 또는 그에 준하는 최신 배포판)이 필요합니다.

## 비밀번호

비밀번호와 로그인 토큰은 Linux의 Secret Service(GNOME Keyring 또는 KeePassXC 등 데스크톱의 표준 자격 증명 저장소)에 저장됩니다. 대부분의 Linux 데스크톱 환경에는 기본으로 포함되어 있습니다.

## 제거

메일과 설정(`~/.var/app/net.yangkx.catmail/`)을 유지한 채 앱만 제거하려면 다음 명령어를 실행하세요.

```sh
flatpak uninstall --user net.yangkx.catmail
```

메일과 설정까지 모두 삭제하려면 다음 명령어를 실행하세요.

```sh
flatpak uninstall --user --delete-data net.yangkx.catmail
```
