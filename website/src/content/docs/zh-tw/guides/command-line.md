---
title: 命令列
description: 用 catmail 指令在終端機中收發與整理郵件。
sidebar:
  order: 6
---

`catmail` 指令能在終端機中做到應用程式能做的事：新增帳號、同步、閱讀、搜尋、寫信與整理郵件。Flatpak 已內附它（`flatpak run --command=catmail net.yangkx.catmail`），各系統也有單獨的下載檔，請見[下載](/zh-tw/download/)。

執行 `catmail --help` 或 `catmail <指令> --help` 查看所有選項。郵件以 `catmail ls` 顯示的 id 指稱。有多個帳號時，請在需要的指令中用 `-a <地址>` 指定帳號。

## 帳號

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

用密碼登入時，`account add` 會提示輸入密碼；加上 `--password-stdin` 則從標準輸入的第一行讀取。伺服器預設使用 TLS，連接埠 993 和 465，可以用 `--imap-security`、`--smtp-security`、`--imap-port`、`--smtp-port` 修改。伺服器接受登入後才會儲存帳號。在服務商那裡改了密碼之後，用 `catmail account password <帳號>` 輸入新密碼。

`--oauth google` 或 `--oauth microsoft` 會在瀏覽器中登入。機器上沒有瀏覽器時，在任一裝置上開啟它輸出的網址，再把瀏覽器最後跳轉到的網址貼回來。登入過期後，用 `catmail account reauth <帳號>` 重新登入。

`catmail identity add` 新增另一個寄件地址，`catmail identity password <id>` 替它更換密碼或 API 金鑰，其他操作請見 `catmail identity --help`。

## 同步與閱讀

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:王小明 季度報告
```

- `sync` 同步一次資料夾與郵件清單。`watch` 持續同步所有帳號，直到按下 `Ctrl+C`。
- `ls` 不帶資料夾時列出資料夾。郵件清單中，`*` 表示未讀，`!` 表示旗標，`@` 表示有附件。`--only` 可以是 `unread`、`read`、`flagged` 或 `unflagged`，`search` 也支援。
- `read` 必要時會先下載郵件，再顯示內文。它不會把郵件標為已讀，要標記請用 `catmail mark 42 --read`。`--save` 會把附件存到一個資料夾。
- `search` 搜尋主旨、地址與已下載的內文，每個詞都必須相符；`from:`、`to:`、`subject:` 只搜尋單一欄位。中文、日文、韓文以子字串比對。`--server` 也會向伺服器查詢內文尚未下載的郵件。

## 寫信與寄信

```sh
catmail compose --to sam@example.com -s 週報 --body-file report.txt --attach report.pdf
catmail reply 42 --all --body '收到，謝謝！'
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`、`reply`、`forward` 預設存為草稿，方便先檢查；加上 `--send` 直接寄出。`--body-file -` 會從標準輸入讀取內文。

寄出的郵件都會經過寄件匣。`catmail outbox` 列出尚未寄完的郵件。如果郵件交給伺服器的那一刻連線中斷，catmail 無法得知它是否送達，也絕不會自行重寄：請先向收件人確認，再用 `catmail outbox mark-sent` 或 `catmail outbox retry`。

## 整理

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` 會把郵件移到垃圾桶，加上 `--permanent` 則永久刪除。`label` 用於 Gmail。

變更會先在本機生效，隨即同步到伺服器。連不上伺服器時，變更會排隊等候：`catmail ops` 列出它們，`catmail sync` 或 `catmail ops flush` 會把它們送到伺服器。

## 規則與封鎖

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

`catmail rules` 管理每個帳號的本機規則（`list`、`add`、`edit`、`mv`、`enable`、`disable`、`rm`、`run`、`preview`），以及審核 AI 代理程式草擬的規則（`drafts`、`apply`、`discard`）。`catmail block`、`unblock` 與 `blocked` 管理所有帳號共用的封鎖清單，請見[規則與封鎖](/zh-tw/guides/rules/)。

## 備份與還原

```sh
catmail backup ~/Backups                 # 在這裡寫出 catmail-<日期>-<時間>.catmailbackup
catmail backup --full ~/Backups          # 連同已下載到本機的郵件
catmail backup --passwords ~/Backups     # 帶上密碼，以它詢問的通行碼加密
catmail restore --check FILE             # 讀完整個檔案，說明裡面有什麼
catmail restore FILE                     # 取代本機既有的內容；--replace 不詢問
```

備份裡有帳號、規則、草稿、寄件匣和設定；加上 `--full` 才帶郵件，加上 `--passwords` 才帶密碼（還原時會詢問通行碼，`--passphrase-stdin` 從標準輸入讀取），請見[備份與還原](/zh-tw/guides/backup/)。在另一台電腦上還原之後，`catmail sync` 會指出哪些帳號需要 `catmail account password` 或 `catmail account reauth`。

## 在指令碼中使用

任何指令加上 `--json` 都會輸出程式可讀的格式。結束狀態碼代表結果：

| 狀態碼 | 意義 |
|---|---|
| `0` | 完成 |
| `1` | 失敗 |
| `2` | 用法錯誤 |
| `3` | 尚未完成，但已記下：`catmail sync`、`ops flush` 或 `outbox flush` 會完成它 |
| `4` | 郵件可能已送達，也可能沒有：請見 `catmail outbox` |

## 應用程式開著的時候

同一時間只能有一個 catmail 使用你的郵件資料。應用程式執行期間（包括在背景執行時），命令列無法開啟同一份資料，並會提示你。請先結束應用程式，或讓指令碼和代理程式透過 [MCP](/zh-tw/guides/ai-agents/) 使用應用程式。要在沒有安裝應用程式的機器上保持郵件同步，可以執行 `catmail watch`；也要提供 MCP 時則執行 `catmail serve`。

`--data-dir` 和 `--config-dir`（或 `CATMAIL_DATA_DIR`、`CATMAIL_CONFIG_DIR`）可以讓命令列使用其他資料夾，請見[資料存放位置](/zh-tw/guides/data-locations/)。
