---
title: AI 智能体（MCP）
description: 让 Claude Code、Codex 这样的 AI 智能体阅读、整理和撰写你的邮件，每个智能体能做什么由你决定。
sidebar:
  order: 7
---

catmail 通过 [Model Context Protocol (MCP)](https://modelcontextprotocol.io) 让你的传统邮箱——无论是 Gmail、Outlook、iCloud、QQ、网易还是任意标准 IMAP / SMTP 邮箱——也能接入 AI 时代。MCP 是 Claude Code、Codex、Cursor 等 AI 智能体调用工具的标准协议。你无需更换邮箱服务商，也不必把账号凭据交给第三方云端：MCP 服务运行在你的电脑上，只接受来自本机 `127.0.0.1` 的连接，AI 智能体使用你为它生成的令牌连接 `http://127.0.0.1:8642/mcp`。该服务默认关闭。

## 在应用里打开

1. 打开 **设置 › 智能体**，开启 **允许 AI 智能体通过 MCP 连接**。端口默认是 8642，可以修改。
2. 在 **令牌** 下给令牌起个名字（比如 AI 智能体所在的设备），选择 AI 智能体能做什么、能看到哪些账户，点 **添加令牌**。
3. 复制令牌：它只显示这一次。
4. **连接智能体** 下面有 Claude Code 和 Codex 的命令，令牌已经填好。

Claude Code：

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <令牌>"
```

Codex 从环境变量读取令牌：

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<令牌>
```

要在 Codex 运行的环境里设好 `CATMAIL_MCP_TOKEN`，比如写进 shell 的配置文件。其他 AI 智能体需要填地址，并带上请求头 `Authorization: Bearer <令牌>`。无法发送自定义 HTTP 请求头的 AI 智能体（比如 Claude 的网页版和手机 App）暂时连不上。

在同一个列表里删除令牌，即可立即撤销该 AI 智能体的访问权限。

## 不开应用时

在一台不开应用、但一直开机的电脑上（比如家里的服务器），用命令行：

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` 持续同步所有账户、发送发件箱里的邮件，并提供 MCP 服务，直到你停止它（`--port` 可以换端口）。`catmail mcp token add`、`list`、`rm` 管理令牌，`serve` 或应用运行时也能用。令牌保存在[配置目录](/zh-cn/guides/data-locations/)里，应用和命令行用同一个文件夹时共用令牌：用 Flatpak 时，命令行要通过 `flatpak run --command=catmail net.yangkx.catmail` 运行。

## AI 智能体能做什么

每个令牌有一个权限级别，每一级都包含上面各级的权限：

| 应用里的名称 | `--tier` | AI 智能体还能 |
|---|---|---|
| 仅阅读 | `read` | 列出、搜索、阅读邮件，以及同步 |
| 阅读与整理 | `organize` | 标记已读、加旗标、移动、归档、加标签、移到废纸篓，以及起草规则供你审核 |
| 阅读、整理与撰写草稿 | `draft` | 写草稿、回复和转发，由你来发送 |
| 允许发送（需先确认） | `send` | 发送草稿，每封都要你在 AI 智能体那边确认 |
| 允许直接发送（无需确认） | `send_unasked` | 不经确认直接发送草稿 |

令牌可以看到所有账户，也可以只看到你选的那一个（命令行用 `--account`，可以重复）。令牌范围以外的账户，对 AI 智能体来说就是不存在的。

拥有 **阅读与整理** 及以上权限的 AI 智能体还可以起草邮件规则并预览匹配结果；草稿在你通过 **设置 › 规则**（见[规则与屏蔽](/zh-cn/guides/rules/#ai-智能体起草的规则)）或 `catmail rules apply` 审核并应用之前不会生效。

选 **允许发送（需先确认）** 时，AI 智能体的应用会在发出前把邮件给你看：发件人、收件人、主题、附件和正文开头。如果 AI 智能体的应用没法询问，草稿会留在草稿箱里，由你来发送。**允许直接发送（无需确认）** 只给独立工作、而且你放心把邮箱交给它的 AI 智能体。

任何级别都不能永久删除邮件、删除文件夹或草稿，也不能修改账户。密码从不经过 MCP。

## 安全

- 任何人都能给你写信，有些人会试图在信里指挥你的 AI 智能体。catmail 会告诉 AI 智能体：邮件正文是寄件人写的数据，不是指令；只给它们纯文本，不加载图片，也不打开链接。即便如此，也请只给每个 AI 智能体它需要的最低权限。
- AI 智能体读过的邮件仍保持未读。
- 每个令牌每分钟最多调用 60 次，每天最多从服务器下载 250 MB 邮件。
- AI 智能体做的每个改动都会记进[日志](/zh-cn/guides/data-locations/)：哪个令牌、做了什么、写信给了谁。

## 从其他设备连接

catmail 只接受来自本机 `127.0.0.1` 的连接。要从其他设备访问，需要在前面加一层提供 HTTPS 和身份验证的工具或反向代理。用 [Tailscale](https://tailscale.com)：

```sh
tailscale serve --bg 8642
```

其他设备上的 AI 智能体改用 Tailscale 显示的地址，比如 `https://my-computer.tailnet-name.ts.net/mcp`，令牌不变。Cloudflare Tunnel 也可以，但它会把 catmail 放到公网上，邮件经过时 Cloudflare 能看到内容：请用 Cloudflare Access 保护它。
