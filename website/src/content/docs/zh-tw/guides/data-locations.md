---
title: 資料存放位置
description: catmail 存放郵件、設定與紀錄檔的資料夾位置。
sidebar:
  order: 9
---

catmail 的所有資料都保存在你的裝置上，分為兩個資料夾：

- **資料目錄**：郵件、附件與紀錄檔（`logs/catmail.log`）。
- **設定目錄**：應用程式設定與 MCP 權杖。

| 系統 | 資料目錄 | 設定目錄 |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux（Flatpak） | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

命令列可透過 `--data-dir` 與 `--config-dir` 參數，或環境變數 `CATMAIL_DATA_DIR` 與 `CATMAIL_CONFIG_DIR` 指定其他資料夾。

密碼與登入憑證不存放在這兩個資料夾中，而是保存在系統的鑰匙圈或認證管理員裡。

要把 catmail 搬到另一台電腦，或為帳號、規則與草稿留一份副本，請不要直接複製這兩個資料夾；請改用[備份與還原](/zh-tw/guides/backup/)。

同一個資料目錄同一時間只能由一個 catmail 行程使用。桌面應用執行期間（包含在背景執行時），命令列無法開啟同一個資料目錄，`catmail mcp token` 除外。
