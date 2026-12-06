---
title: コマンドライン
description: catmail コマンドで、ターミナルからメールを読み書き・整理する方法。
sidebar:
  order: 6
---

`catmail` コマンドは、アプリと同じことをターミナルで行えます。アカウントの追加、同期、閲覧、検索、メールの作成と整理です。Flatpak に同梱されているほか（`flatpak run --command=catmail net.yangkx.catmail`）、OS ごとに単体でもダウンロードできます。[ダウンロード](/ja/download/)を参照してください。

すべてのオプションは `catmail --help` または `catmail <コマンド> --help` で確認できます。メールは `catmail ls` が表示する id で指定します。アカウントが複数ある場合は、必要なコマンドで `-a <アドレス>` を付けてアカウントを指定します。

## アカウント

```sh
catmail account add --email me@example.com --imap-host imap.example.com --smtp-host smtp.example.com
catmail account add --oauth google
catmail account list
```

パスワードで追加する場合、`account add` はパスワードの入力を求めます。`--password-stdin` を付けると標準入力の 1 行目から読み取ります。サーバーは特に指定しなければ TLS、ポート 993 と 465 を使います（`--imap-security`、`--smtp-security`、`--imap-port`、`--smtp-port` で変更できます）。サーバーがログインを受け付けてから、アカウントが保存されます。プロバイダーでパスワードを変更したあとは、`catmail account password <アカウント>` で新しいパスワードを入力します。

`--oauth google` または `--oauth microsoft` はブラウザでサインインします。ブラウザのないマシンでは、表示されたアドレスを任意の端末で開き、最後にブラウザが移動した先のアドレスを貼り付けます。サインインの期限が切れたら `catmail account reauth <アカウント>` で再サインインします。

`catmail identity add` で送信アドレスを追加でき、`catmail identity password <id>` でそのパスワードや API キーを変更できます。そのほかの操作は `catmail identity --help` を参照してください。

## 同期と閲覧

```sh
catmail sync
catmail ls
catmail ls INBOX -n 20
catmail ls INBOX --only unread
catmail read 42
catmail read 42 --save ~/Downloads
catmail search from:山田 四半期報告
```

- `sync` はフォルダとメールの一覧を 1 回同期します。`watch` は `Ctrl+C` を押すまで、すべてのアカウントを同期し続けます。
- `ls` はフォルダを指定しないとフォルダの一覧を表示します。メールの一覧では、`*` が未読、`!` がフラグ、`@` が添付ファイルありを表します。`--only` には `unread`、`read`、`flagged`、`unflagged` を指定でき、`search` でも使えます。
- `read` は必要に応じてメールをダウンロードし、本文を表示します。既読にはしないので、既読にするには `catmail mark 42 --read` を使います。`--save` は添付ファイルをフォルダに保存します。
- `search` は件名、アドレス、ダウンロード済みの本文を検索します。すべての語に一致する必要があり、`from:`、`to:`、`subject:` で 1 つの項目だけを検索します。中国語・日本語・韓国語は部分一致で検索します。`--server` を付けると、本文が未ダウンロードのメールについてサーバーにも問い合わせます。

## メールの作成と送信

```sh
catmail compose --to sam@example.com -s 週報 --body-file report.txt --attach report.pdf
catmail reply 42 --all --body 'ありがとうございます！'
catmail forward 42 --to sam@example.com
catmail draft list
catmail send 7
```

`compose`、`reply`、`forward` は下書きとして保存するので、先に確認できます。すぐに送信するには `--send` を付けます。`--body-file -` は本文を標準入力から読み取ります。

送信するメールはすべて送信トレイを通ります。`catmail outbox` はまだ送信が終わっていないメールを表示します。メールをサーバーに渡した瞬間に接続が切れると、catmail には届いたかどうかがわからず、自動で再送信することは決してありません。受信者に確認してから、`catmail outbox mark-sent` または `catmail outbox retry` を使ってください。

## 整理

```sh
catmail mark 42 43 --read --flag
catmail archive 42
catmail mv 42 --to Projects
catmail rm 42
catmail label 42 --add Work
catmail folder add 2026 --parent Archive
```

`rm` はメールをゴミ箱に移します。`--permanent` を付けると完全に削除します。`label` は Gmail 用です。

変更はまずこのコンピューター上で行われ、すぐにサーバーに反映されます。サーバーにつながらないときは変更が待機します。`catmail ops` で一覧を表示し、`catmail sync` または `catmail ops flush` でサーバーに送ります。

## ルールとブロック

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

`catmail rules` はアカウントごとのローカルルール（`list`、`add`、`edit`、`mv`、`enable`、`disable`、`rm`、`run`、`preview`）と、AI エージェントが提案した下書きの確認（`drafts`、`apply`、`discard`）を管理します。`catmail block`、`unblock`、`blocked` はすべてのアカウント共通のブロックリストを管理します。[ルールとブロック](/ja/guides/rules/)を参照してください。

## バックアップと復元

```sh
catmail backup ~/Backups                 # ここに catmail-<日付>-<時刻>.catmailbackup を書き出す
catmail backup --full ~/Backups          # ここにダウンロード済みのメールも含める
catmail backup --passwords ~/Backups     # パスワードも含め、尋ねられたパスフレーズで暗号化する
catmail restore --check FILE             # ファイル全体を読んで内容を表示する
catmail restore FILE                     # このコンピュータの内容を置き換える。--replace は確認しない
```

バックアップにはアカウント、ルール、下書き、送信トレイ、設定が入ります。メールは `--full` を付けたときだけ、パスワードは `--passwords` を付けたときだけ入ります（復元時にパスフレーズを尋ねます。`--passphrase-stdin` で標準入力から渡せます）。[バックアップと復元](/ja/guides/backup/)を参照してください。別のコンピュータで復元したあと、`catmail sync` がどのアカウントに `catmail account password` や `catmail account reauth` が必要かを示します。

## スクリプトで使う

どのコマンドも `--json` を付けると、プログラムで読める形式で出力します。終了ステータスは結果を表します：

| ステータス | 意味 |
|---|---|
| `0` | 完了 |
| `1` | 失敗 |
| `2` | 使い方の誤り |
| `3` | まだ終わっていないが記録済み：`catmail sync`、`ops flush`、`outbox flush` で実行される |
| `4` | メールが届いたかどうか不明：`catmail outbox` を参照 |

## アプリが起動しているとき

メールのデータを同時に使える catmail は 1 つだけです。アプリの起動中（バックグラウンド常駐を含む）は、コマンドラインから同じデータを開けず、その旨が表示されます。先にアプリを終了するか、スクリプトやエージェントから [MCP](/ja/guides/ai-agents/) 経由でアプリを使ってください。アプリのないマシンでメールを同期し続けるには `catmail watch` を、MCP も提供するには `catmail serve` を実行します。

`--data-dir` と `--config-dir`（または `CATMAIL_DATA_DIR`、`CATMAIL_CONFIG_DIR`）で、コマンドラインに別のフォルダを使わせることができます。[データの保存場所](/ja/guides/data-locations/)を参照してください。
