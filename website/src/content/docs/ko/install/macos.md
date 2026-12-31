---
title: macOS에 설치
description: Apple Silicon Mac에 catmail을 설치하세요.
sidebar:
  label: macOS
---

macOS 12 이상이 설치된 Apple Silicon Mac이 필요합니다(로그인 시 자동 실행은 macOS 13 이상 필요).

## 데스크톱 앱

1. [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest)에서 `catmail-<version>-aarch64.dmg`를 다운로드하세요. 이 디스크 이미지는 Apple의 서명과 공증을 받았습니다.
2. 파일을 열고 **catmail**을 **응용 프로그램** 폴더로 드래그하세요.

### 업데이트

두 번째로 실행할 때 catmail이 업데이트를 자동으로 확인할지 묻습니다. 새 버전이 준비되면 릴리스 노트를 보여 주며 사용자가 확인한 뒤에만 설치합니다. 앱 메뉴에서도 언제든지 업데이트를 확인할 수 있습니다.

## 명령줄 도구

`catmail-<version>-aarch64-macos.tar.gz`를 다운로드하여 `catmail` 실행 파일을 `PATH`에 추가하세요.

## 비밀번호

비밀번호와 로그인 토큰은 macOS 로그인 키체인에 저장됩니다.

## 제거

catmail을 종료하고 **응용 프로그램** 폴더에서 휴지통으로 이동하세요. 로컬 메일과 설정까지 삭제하려면 `~/Library/Application Support/net.yangkx.catmail`을 삭제하고, 저장된 비밀번호를 지우려면 키체인 접근 앱에서 `catmail` 항목을 삭제하세요.
