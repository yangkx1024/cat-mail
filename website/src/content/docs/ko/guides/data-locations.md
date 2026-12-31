---
title: 데이터 저장 위치
description: catmail이 메일, 설정, 로그를 저장하는 폴더 위치입니다.
sidebar:
  order: 9
---

catmail은 모든 데이터를 사용자 기기의 두 폴더에 보관합니다.

- **데이터**: 메일, 첨부 파일 및 로그(`logs/catmail.log`).
- **설정**: 앱 설정 및 MCP 토큰.

| 운영체제 | 데이터 | 설정 |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux (Flatpak) | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

명령줄에서는 `--data-dir` 및 `--config-dir` 옵션이나 `CATMAIL_DATA_DIR`, `CATMAIL_CONFIG_DIR` 환경 변수로 다른 폴더를 지정할 수 있습니다.

비밀번호와 로그인 토큰은 이 폴더들에 저장되지 않고 시스템 키링에 보관됩니다.

catmail을 다른 컴퓨터로 옮기거나 계정, 규칙, 임시보관 메일의 사본을 보관할 때는 이 폴더들을 직접 복사하지 말고 [백업 및 복원](/ko/guides/backup/)을 사용하세요.

데이터 폴더는 한 번에 하나의 catmail 인스턴스만 사용할 수 있습니다. 앱이 백그라운드에서라도 실행 중이면 `catmail mcp token`을 제외한 명령줄 도구는 같은 폴더를 열 수 없습니다.
