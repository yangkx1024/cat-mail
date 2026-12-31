---
title: 명령줄
description: catmail 명령어로 터미널에서 메일을 읽고 쓰고 정리하세요.
sidebar:
  order: 6
---

`catmail` 명령어는 앱이 하는 모든 작업을 터미널에서 수행합니다. 계정 추가, 동기화, 읽기, 검색, 작성, 정리까지 모두 가능합니다. Flatpak에 함께 포함되어 있으며(`flatpak run --command=catmail net.yangkx.catmail`) 각 운영체제용 단독 실행 파일로도 내려받을 수 있습니다. 자세한 내용은 [다운로드](/ko/download/)를 참고하세요.

모든 옵션은 `catmail --help` 또는 `catmail <command> --help`로 확인할 수 있습니다. 메일은 `catmail ls`에 표시되는 ID로 지정합니다. 계정이 둘 이상인 경우 명령어가 계정을 요구할 때 `-a <address>` 옵션으로 지정하세요.

## 계정

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

비밀번호 방식에서는 `account add`가 비밀번호를 입력받거나 `--password-stdin`으로 표준 입력의 첫 줄에서 읽습니다. 별도 지정이 없으면 포트 993 및 465에서 TLS를 사용합니다(`--imap-security`, `--smtp-security`, `--imap-port`, `--smtp-port`로 변경 가능). 계정은 서버가 로그인을 수락한 뒤에만 저장됩니다. 메일 서비스에서 비밀번호를 변경한 경우에는 `catmail account password <account>`로 새 비밀번호를 등록하세요.

`--oauth google` 또는 `--oauth microsoft`를 사용하면 브라우저가 열려 로그인할 수 있습니다. 원격 서버처럼 브라우저가 없는 환경에서는 출력된 URL을 다른 기기의 브라우저에서 열어 로그인을 마친 뒤 최종 리디렉션 URL을 터미널에 붙여 넣으세요. 로그인이 만료되면 `catmail account reauth <account>`로 다시 로그인합니다.

`catmail identity add`로 다른 보내는 주소를 추가할 수 있고, `catmail identity password <id>`로 해당 주소의 새 비밀번호나 SMTP API 키를 설정할 수 있습니다. 나머지 하위 명령은 `catmail identity --help`에서 확인하세요.

## 동기화 및 읽기

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:alex "quarterly report"
```

- `sync`는 폴더와 메일 목록을 한 번 가져옵니다. `watch`는 `Ctrl+C`를 누를 때까지 모든 계정을 계속 동기화합니다.
- 폴더 이름 없이 `ls`를 실행하면 폴더 목록을 보여 줍니다. 메일 목록에서는 `*`가 안 읽음, `!`가 플래그됨, `@`가 첨부 파일을 뜻합니다. `--only`에는 `unread`, `read`, `flagged`, `unflagged`를 지정할 수 있으며 `search`에서도 사용할 수 있습니다.
- `read`는 필요한 경우 메일을 내려받아 본문을 출력합니다. 메일을 읽어도 자동으로 읽음 표시가 되지 않으므로 필요하면 `catmail mark 42 --read`를 실행하세요. `--save` 옵션은 첨부 파일을 지정한 폴더에 저장합니다.
- `search`는 제목, 주소, 다운로드된 메일 본문을 검색합니다. 입력한 모든 단어가 일치해야 하며 `from:`, `to:`, `subject:`로 특정 필드만 검색할 수 있습니다. 중국어, 일본어, 한국어 텍스트는 부분 일치(부분 문자열 검색)를 지원합니다. `--server`를 추가하면 아직 본문을 내려받지 않은 메일에 대해서도 서버에 검색을 요청합니다.

## 작성 및 발송

```sh
catmail compose --to sam@example.com -s "Weekly report" --body-file report.txt --attach report.pdf
catmail reply 42 --all --body "Thanks!"
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`, `reply`, `forward`는 먼저 검토할 수 있도록 임시보관 메일로 저장합니다. 바로 보내려면 `--send`를 추가하세요. `--body-file -`를 지정하면 표준 입력에서 본문을 읽습니다.

발송하는 모든 메일은 보낼편지함을 거칩니다. `catmail outbox`로 아직 전송되지 않은 메일을 확인할 수 있습니다. 메일을 서버에 전달한 직후 연결이 끊어지면 catmail은 도착 여부를 알 수 없으며 절대 자동으로 재전송하지 않습니다. 받는 사람에게 확인한 뒤 `catmail outbox mark-sent` 또는 `catmail outbox retry`를 사용하세요.

## 정리

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm`은 메일을 휴지통으로 이동하며, `--permanent`를 붙이면 영구 삭제합니다. `label`은 Gmail 전용입니다.

모든 변경 사항은 컴퓨터에 먼저 적용된 뒤 바로 서버로 전송됩니다. 서버에 연결할 수 없는 경우 대기열에 쌓이며 `catmail ops`로 확인하고 `catmail sync` 또는 `catmail ops flush`로 전송할 수 있습니다.

## 규칙 및 차단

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

`catmail rules`는 각 계정의 로컬 규칙(`list`, `add`, `edit`, `mv`, `enable`, `disable`, `rm`, `run`, `preview`)을 관리하고 AI 에이전트가 작성한 규칙 초안을 검토(`drafts`, `apply`, `discard`)합니다. `catmail block`, `unblock`, `blocked`는 모든 계정에 공통으로 적용되는 차단 목록을 관리합니다. 자세한 내용은 [규칙 및 차단된 보낸 사람](/ko/guides/rules/)을 참고하세요.

## 백업 및 복원

```sh
catmail backup ~/Backups                 # 해당 폴더에 catmail-<date>-<time>.catmailbackup 생성
catmail backup --full ~/Backups          # 다운로드된 메일도 함께 포함
catmail backup --passwords ~/Backups     # 비밀번호 포함 (입력한 암호로 암호화)
catmail restore --check FILE             # 파일 전체를 읽고 포함된 내용 확인
catmail restore FILE                     # 현재 컴퓨터의 데이터를 대체 (--replace로 확인 생략)
```

백업에는 계정, 규칙, 임시보관 메일, 보낼편지함, 설정이 포함되며, 메일은 `--full`을 지정한 경우에만, 비밀번호는 `--passwords`를 지정한 경우에만 포함됩니다(복원 시 암호를 묻고 `--passphrase-stdin`으로 표준 입력에서 읽을 수 있음). 자세한 내용은 [백업 및 복원](/ko/guides/backup/)을 참고하세요. 다른 컴퓨터에서 복원한 뒤 `catmail sync`를 실행하면 `catmail account password` 또는 `catmail account reauth`가 필요한 계정을 안내합니다.

## 스크립트

프로그램에서 읽을 수 있는 출력이 필요하면 어떤 명령에든 `--json`을 추가하세요. 종료 코드(exit status)의 의미는 다음과 같습니다.

| 코드 | 의미 |
|---|---|
| `0` | 완료 |
| `1` | 실패 |
| `2` | 잘못된 사용법 |
| `3` | 로컬 대기열에 추가됨 (`catmail sync`, `ops flush` 또는 `outbox flush`로 완료) |
| `4` | 메일 전송 여부가 불확실함 (`catmail outbox` 확인) |

## 앱이 열려 있는 동안

메일 데이터 폴더에는 한 번에 하나의 `catmail` 프로세스만 접근할 수 있습니다. 앱이 실행 중일 때(백그라운드 포함)는 명령줄 도구가 같은 데이터 폴더를 열 수 없으며 오류를 출력합니다. 앱을 먼저 종료하거나, 스크립트와 AI 에이전트가 [MCP](/ko/guides/ai-agents/)를 통해 실행 중인 앱에 연결하도록 하세요. 앱을 쓰지 않는 컴퓨터에서는 `catmail watch`로 메일을 동기화하거나 `catmail serve`로 동기화와 MCP 서버를 함께 실행할 수 있습니다.

`--data-dir` 및 `--config-dir`(또는 환경 변수 `CATMAIL_DATA_DIR`, `CATMAIL_CONFIG_DIR`)로 명령줄이 다른 폴더를 사용하도록 지정할 수 있습니다. 자세한 내용은 [데이터 저장 위치](/ko/guides/data-locations/)를 참고하세요.
