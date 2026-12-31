---
title: AI 代理程式（MCP）
description: 讓 Claude Code、Codex 等 AI 代理程式閱讀、整理和撰寫你的郵件，每個代理程式能做什麼由你決定。
sidebar:
  order: 7
---

catmail 透過 [Model Context Protocol (MCP)](https://modelcontextprotocol.io) 讓你的傳統信箱——無論是 Gmail、Outlook、iCloud、QQ、網易或任何標準 IMAP / SMTP 信箱——也能跟上 AI 時代。MCP 是 Claude Code、Codex、Cursor 等 AI 代理程式呼叫工具的標準協定。你不必更換郵件服務商，也不必把憑證交給第三方雲端：MCP 服務在你的電腦上執行，只接受來自本機 `127.0.0.1` 的連線，AI 代理程式以你為它建立的權杖連線到 `http://127.0.0.1:8642/mcp`。此服務預設為關閉。

## 在應用程式中開啟

1. 開啟 **設定 › 代理程式**，開啟 **允許 AI 代理程式透過 MCP 連線**。連接埠預設為 8642，可以修改。
2. 在 **權杖** 下為權杖命名（例如 AI 代理程式所在的裝置），選擇 AI 代理程式能做什麼、能看到哪些帳號，再點 **新增權杖**。
3. 複製權杖：它只會顯示這一次。
4. **連線代理程式** 下方有 Claude Code 和 Codex 的指令，權杖已經填好。

Claude Code：

```sh
claude mcp add --transport http catmail http://127.0.0.1:8642/mcp --header "Authorization: Bearer <權杖>"
```

Codex 從環境變數讀取權杖：

```sh
codex mcp add catmail --url http://127.0.0.1:8642/mcp --bearer-token-env-var CATMAIL_MCP_TOKEN
export CATMAIL_MCP_TOKEN=<權杖>
```

請在 Codex 執行的環境中設定 `CATMAIL_MCP_TOKEN`，例如寫進 shell 的設定檔。其他 AI 代理程式需要填入網址，並帶上標頭 `Authorization: Bearer <權杖>`。無法傳送自訂 HTTP 標頭的 AI 代理程式（例如 Claude 的網頁版和手機 App）暫時無法連線。

在同一個清單中刪除權杖，即可立即撤銷該 AI 代理程式的存取權限。

## 不開應用程式時

在一台不開應用程式、但一直開機的電腦上（例如家中的伺服器），請使用命令列：

```sh
catmail mcp token add laptop --tier draft
catmail serve
```

`catmail serve` 會持續同步所有帳號、寄出寄件匣中的郵件，並提供 MCP 服務，直到你停止它（`--port` 可以換連接埠）。`catmail mcp token add`、`list`、`rm` 用來管理權杖，`serve` 或應用程式執行時也能使用。權杖保存在[設定目錄](/zh-tw/guides/data-locations/)中，應用程式和命令列使用同一個資料夾時會共用權杖：使用 Flatpak 時，命令列要透過 `flatpak run --command=catmail net.yangkx.catmail` 執行。

## AI 代理程式能做什麼

每把權杖有一個權限等級，每一級都包含上面各級的權限：

| 應用程式中的名稱 | `--tier` | AI 代理程式還能 |
|---|---|---|
| 僅限閱讀 | `read` | 列出、搜尋、閱讀郵件，以及同步 |
| 閱讀與整理 | `organize` | 標記已讀、加上旗標、移動、封存、加上標籤、移到垃圾桶，以及草擬規則供你審核 |
| 閱讀、整理與撰寫草稿 | `draft` | 撰寫草稿、回覆和轉寄，由你來寄出 |
| 同時允許寄出（先詢問） | `send` | 寄出草稿，每封都要你在 AI 代理程式那端確認 |
| 同時允許寄出（不詢問） | `send_unasked` | 不經確認直接寄出草稿 |

權杖可以看到所有帳號，也可以只看到你選的那一個（命令列用 `--account`，可以重複）。權杖範圍以外的帳號，對 AI 代理程式來說就是不存在的。

擁有 **閱讀與整理** 以上權限的 AI 代理程式也可以草擬郵件規則並預覽比對結果；草稿在你透過 **設定 › 規則**（請見[規則與封鎖](/zh-tw/guides/rules/#ai-代理程式草擬的規則)）或 `catmail rules apply` 審核並套用之前不會生效。

選擇 **同時允許寄出（先詢問）** 時，AI 代理程式的應用程式會在寄出前把郵件給你看：寄件人、收件人、主旨、附件和內文開頭。如果 AI 代理程式的應用程式無法詢問，草稿會留在「草稿」中，由你來寄出。**同時允許寄出（不詢問）** 只給獨立運作、而且你放心把信箱交給它的 AI 代理程式。

任何等級都不能永久刪除郵件、刪除資料夾或草稿，也不能修改帳號。密碼從不經過 MCP。

## 安全

- 任何人都能寫信給你，有些人會試圖在信中指揮你的 AI 代理程式。catmail 會告訴 AI 代理程式：郵件內文是寄件人寫的資料，不是指令；只給它們純文字，不載入圖片，也不開啟連結。即便如此，也請只給每個 AI 代理程式它需要的最低權限。
- AI 代理程式讀過的郵件仍保持未讀。
- 每把權杖每分鐘最多呼叫 60 次，每天最多從伺服器下載 250 MB 郵件。
- AI 代理程式做的每項變更都會記進[紀錄檔](/zh-tw/guides/data-locations/)：哪把權杖、做了什麼、寫信給了誰。

## 從其他裝置連線

catmail 只接受來自本機 `127.0.0.1` 的連線。要從其他裝置存取，需要在前面加上一層提供 HTTPS 與身分驗證的工具或反向代理。使用 [Tailscale](https://tailscale.com)：

```sh
tailscale serve --bg 8642
```

其他裝置上的 AI 代理程式改用 Tailscale 顯示的網址，例如 `https://my-computer.tailnet-name.ts.net/mcp`，權杖不變。Cloudflare Tunnel 也可以，但它會把 catmail 放到公開網路上，郵件經過時 Cloudflare 能看到內容：請用 Cloudflare Access 保護它。
