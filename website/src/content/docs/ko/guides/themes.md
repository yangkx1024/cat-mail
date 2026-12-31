---
title: 테마
description: catmail의 색상을 선택하거나 사용 중인 터미널의 색상표를 가져오세요.
sidebar:
  order: 4
---

**설정 › 화면**에서 **시스템**, **라이트**, **다크** 중 하나를 선택하세요. **시스템**은 컴퓨터의 라이트/다크 모드를 따릅니다. 그런 다음 **라이트 테마**와 **다크 테마**를 각각 고르면 catmail이 현재 화면 모드에 맞는 테마를 적용합니다.

catmail에는 자체 라이트·다크 테마 외에도 Catppuccin Latte와 Mocha, Gruvbox Light와 Dark, Solarized Light와 Dark, Nord, Tokyo Night, Dracula가 기본 포함되어 있습니다.

## 테마 가져오기

catmail은 사용 중인 터미널의 색상표를 그대로 쓸 수 있습니다. 모든 테마는 배경색, 전경색, 그리고 16가지 터미널 색상으로 구성되므로 마음에 드는 터미널 색상표를 메일 앱에서도 똑같이 즐길 수 있습니다.

1. **설정 › 화면**에서 **테마 가져오기**를 클릭하고 파일을 선택하세요.
2. catmail이 테마(파일에 여러 개가 들어 있다면 각각)를 미리 보여 줍니다. **가져오기**를 클릭하세요.

단일 테마를 가져오면 catmail이 해당 라이트 또는 다크 모드에 즉시 적용합니다. 가져온 테마는 목록에 **가져옴** 배지가 표시됩니다.

catmail은 Alacritty(`.toml`), kitty(`.conf`), Ghostty, WezTerm(`.toml`), Windows Terminal(`.json`), iTerm2(`.itermcolors`), foot(`.ini`), Xresources, base16 및 base24(`.yaml`), 그리고 GPUI Kit 테마(`.json`)를 읽을 수 있습니다. 파일 이름과 무관하게 파일 내용을 분석해 형식을 자동으로 인식합니다.

## 테마 폴더

가져온 테마는 catmail [설정 폴더](/ko/guides/data-locations/) 안의 `themes` 폴더에 파일로 저장됩니다. **테마 폴더 열기**를 클릭해 열 수 있으며, 직접 파일을 수정하거나 삭제할 수 있습니다. catmail은 시작할 때 이 폴더를 읽어 들입니다.
