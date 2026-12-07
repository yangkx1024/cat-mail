---
title: 数据存放位置
description: catmail 存放邮件、设置和日志的文件夹。
sidebar:
  order: 9
---

catmail 的所有数据都在你的设备上，分两个文件夹：

- **数据目录**：邮件、附件和日志（`logs/catmail.log`）。
- **配置目录**：设置和 MCP 令牌。

| 系统 | 数据目录 | 配置目录 |
|---|---|---|
| Linux | `~/.local/share/catmail` | `~/.config/catmail` |
| Linux（Flatpak） | `~/.var/app/net.yangkx.catmail/data/catmail` | `~/.var/app/net.yangkx.catmail/config/catmail` |
| macOS | `~/Library/Application Support/net.yangkx.catmail` | `~/Library/Application Support/net.yangkx.catmail` |
| Windows | `%APPDATA%\yangkx\catmail\data` | `%APPDATA%\yangkx\catmail\config` |

命令行可以改用别的文件夹：`--data-dir` 和 `--config-dir`，或者环境变量 `CATMAIL_DATA_DIR` 和 `CATMAIL_CONFIG_DIR`。

密码和登录凭据不在这两个文件夹里，而是在系统的密钥环里。

要把 catmail 搬到另一台电脑，或者为账户、规则和草稿留一份副本，请不要直接复制这两个文件夹；请改用[备份与恢复](/zh-cn/guides/backup/)。

同一个数据目录同时只能由一个 catmail 使用。应用运行期间（包括在后台常驻时），命令行打不开同一个数据目录，`catmail mcp token` 除外。
