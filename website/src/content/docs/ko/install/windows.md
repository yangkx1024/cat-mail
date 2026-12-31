---
title: Windows에 설치
description: Windows 10 또는 11(x64 또는 ARM64)에 catmail을 설치하세요.
sidebar:
  label: Windows
---

x64 및 ARM64 PC의 Windows 10과 11을 모두 지원합니다.

## 데스크톱 앱

1. [GitHub Releases](https://github.com/yangkx1024/cat-mail/releases/latest)에서 설치 프로그램을 다운로드하세요. 대부분의 PC는 `catmail-<version>-x86_64-setup.exe`, ARM64 PC는 `catmail-<version>-aarch64-setup.exe`를 선택합니다.
2. 설치 프로그램을 실행하세요. catmail은 관리자 권한 요청 없이 현재 사용자 계정에만 설치됩니다. Windows 10에 WebView2(메일 본문을 렌더링하는 Microsoft 웹 구성 요소)가 없는 경우 설치 프로그램이 자동으로 함께 설치합니다.

설치 프로그램이 아직 코드 서명(Windows 개발자 인증서 서명)되지 않았기 때문에 Windows SmartScreen 경고가 표시될 수 있습니다. 이 경우 **추가 정보**를 클릭한 다음 **실행**을 클릭하세요.

### 업데이트

새 버전이 출시되면 catmail이 알려 줍니다. **업데이트 설치**를 클릭해 내려받은 뒤 **재시작하여 업데이트**를 클릭하세요.

## 명령줄 도구

`catmail-<version>-<arch>-windows.zip`을 다운로드하여 `catmail.exe`를 `PATH`에 추가하세요.

## 비밀번호

비밀번호와 로그인 토큰은 Windows 자격 증명 관리자에 저장됩니다.

## 제거

**설정 › 앱 › 설치된 앱**에서 catmail을 제거할 수 있습니다. 메일, 설정, 비밀번호는 그대로 유지되며 로컬 파일은 `%APPDATA%\yangkx\catmail`에 보관됩니다.
