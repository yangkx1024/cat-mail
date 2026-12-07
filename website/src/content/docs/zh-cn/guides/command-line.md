---
title: 命令行
description: 用 catmail 命令在终端里收发和整理邮件。
sidebar:
  order: 6
---

`catmail` 命令能在终端里做应用能做的事：添加账户、同步、阅读、搜索、写信和整理邮件。Flatpak 里自带它（`flatpak run --command=catmail net.yangkx.catmail`），各系统也有单独的下载包，见[下载](/zh-cn/download/)。

运行 `catmail --help` 或 `catmail <命令> --help` 查看全部选项。每封邮件由 `catmail ls` 显示的 ID 标识。有多个账户时，在需要指定账户的命令里传入 `-a <地址>` 来选择。

## 账户

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

用密码登录时，`account add` 会提示输入密码；加上 `--password-stdin` 则从标准输入的第一行读取。服务器默认用 TLS，端口 993 和 465，可以用 `--imap-security`、`--smtp-security`、`--imap-port`、`--smtp-port` 修改。服务器接受登录后才会保存账户。在服务商那里改了密码之后，用 `catmail account password <账户>` 输入新密码。

`--oauth google` 或 `--oauth microsoft` 会打开浏览器登录。如果这台机器没有浏览器（例如远程服务器），可以在另一台设备上打开它输出的地址，完成登录后，把浏览器最后跳转到的地址粘贴回终端。登录过期后，用 `catmail account reauth <账户>` 重新登录。

`catmail identity add` 添加另一个发件地址，`catmail identity password <id>` 为它设置新密码或 SMTP API 密钥，其他操作见 `catmail identity --help`。

## 同步与阅读

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/下载
catmail search from:张三 季度报告
```

- `sync` 同步一次文件夹和邮件列表。`watch` 持续同步所有账户，直到按 `Ctrl+C`。
- `ls` 不带文件夹时列出文件夹。邮件列表里，`*` 表示未读，`!` 表示旗标，`@` 表示有附件。`--only` 可以是 `unread`、`read`、`flagged` 或 `unflagged`，`search` 也支持。
- `read` 会在需要时下载邮件并显示正文。阅读邮件不会将其标为已读；要标为已读，请运行 `catmail mark 42 --read`。`--save` 把附件保存到指定文件夹。
- `search` 搜索主题、地址和已下载的正文，每个词都要匹配；`from:`、`to:`、`subject:` 只搜一个字段。中文、日文和韩文支持按任意连续字词匹配（子串匹配）。`--server` 还会向服务器查询正文没下载的邮件。

## 写信与发信

```sh
catmail compose --to sam@example.com -s 周报 --body-file report.txt --attach report.pdf
catmail reply 42 --all --body '收到，谢谢！'
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`、`reply`、`forward` 默认存为草稿，方便先检查；加上 `--send` 直接发出。`--body-file -` 从标准输入读正文。

发出的邮件都经过发件箱。`catmail outbox` 列出还没发完的邮件。如果邮件交给服务器的那一刻连接断开，catmail 无法知道它是否送达，也绝不会自己重发：先向收件人确认，再用 `catmail outbox mark-sent` 或 `catmail outbox retry`。

## 整理

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` 把邮件移到废纸篓，加 `--permanent` 永久删除。`label` 用于 Gmail。

改动先在本地生效，随即同步到服务器。连不上服务器时改动会排队等待：`catmail ops` 列出它们，`catmail sync` 或 `catmail ops flush` 把它们发到服务器。

## 规则与屏蔽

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

`catmail rules` 管理每个账户的本地规则（`list`、`add`、`edit`、`mv`、`enable`、`disable`、`rm`、`run`、`preview`），以及审核 AI 智能体起草的规则（`drafts`、`apply`、`discard`）。`catmail block`、`unblock` 和 `blocked` 管理所有账户共用的屏蔽列表，见[规则与屏蔽](/zh-cn/guides/rules/)。

## 备份与恢复

```sh
catmail backup ~/Backups                 # 在这里写出 catmail-<日期>-<时间>.catmailbackup
catmail backup --full ~/Backups          # 连同已下载到本机的邮件
catmail backup --passwords ~/Backups     # 带上密码，用它询问的口令加密
catmail restore --check FILE             # 读完整个文件，说明里面有什么
catmail restore FILE                     # 替换本机已有的内容；--replace 不询问
```

备份里有账户、规则、草稿、发件箱和设置；加 `--full` 才带邮件，加 `--passwords` 才带密码（恢复时会问口令，`--passphrase-stdin` 从标准输入读取），见[备份与恢复](/zh-cn/guides/backup/)。在另一台电脑上恢复之后，`catmail sync` 会指出哪些账户需要 `catmail account password` 或 `catmail account reauth`。

## 在脚本里使用

任何命令加上 `--json` 都会输出程序能读的格式。退出码表示结果：

| 退出码 | 含义 |
|---|---|
| `0` | 完成 |
| `1` | 失败 |
| `2` | 用法错误 |
| `3` | 已在本地排队；运行 `catmail sync`、`ops flush` 或 `outbox flush` 完成同步或发送 |
| `4` | 邮件可能已经送达，也可能没有：见 `catmail outbox` |

## 应用开着的时候

同一时间只能有一个 `catmail` 进程访问你的邮件数据。应用运行期间（包括在后台常驻时），命令行打不开同一份数据并会报错提示。请先退出应用，或者让脚本和 AI 智能体通过 [MCP](/zh-cn/guides/ai-agents/) 连接正在运行的应用。在没有桌面应用的机器上，可以运行 `catmail watch` 保持邮件同步，或运行 `catmail serve` 同时提供 MCP 服务。

`--data-dir` 和 `--config-dir`（或者 `CATMAIL_DATA_DIR`、`CATMAIL_CONFIG_DIR`）可以让命令行使用别的文件夹，见[数据存放位置](/zh-cn/guides/data-locations/)。
