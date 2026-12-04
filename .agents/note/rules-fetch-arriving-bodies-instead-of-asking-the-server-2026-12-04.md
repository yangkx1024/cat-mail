# 规则：到达时先取正文，不再问服务器

- 日期：2026-12-04
- 类型：重构

## 背景

规则的"包含字词""不包含字词"在正文没下载时，原先在到达时对每条规则发 `UID SEARCH UID <到达的> <词>`，由服务器判断有没有这些词
（`Session::uid_search_text_in`）。#462 担心按索引搜的服务器在信刚到时答"没有"。在真实的 Gmail、Outlook.com 上测，没看到
延迟，但测出了别的问题：Exchange 只接受 US-ASCII 的搜索（`BADCHARSET (US-ASCII)`，微软 [MS-STANXIMAP] 写明了），中文词
在 Outlook 上搜不了，不带 CHARSET 时还会答空（#463）。加上 Gmail 按整词、QQ 无视 `TEXT`、Coremail 不能搜，同一条规则在
到达时和预览、搜索时的结果不一致。

## 决策

- **到达时先取正文，规则只对本地 FTS 匹配。** 匹配对每个账户、对预览都是同一套（CJK 双字切分）；"服务器答没有是不是真没有"
  的问题整个消失。开着预取时，这些正文提交后本来就要在同一条连接上取（`prefetch::Arrivals`），只是提前，流量不变。
- **只取可能用得上的**：有含字词的规则、大小在它的范围内（存下之前只有大小可用，`RuleCriteria::fits_size`）。不按发件人、
  主题预筛：内存里另写一套头部匹配会与 FTS 的切词对不齐。
- **没开预取也取**，用默认预算和大小上限：服务器的下载限额不看客户端开没开预取。
- **取不到时从严**：拒绝这一封、预算用完、已暂停，这封只看邮件头；"不包含"不匹配。服务器说超限或连接断了：停止再取，已取的
  与邮件头照样存下、规则照样执行，然后同步失败（与 `Arrivals` 一致），预取暂停一天。
- **预览和应用到已有邮件仍问服务器**（`search::for_rule`）：收件箱里多半没有正文，逐封下载不现实，用户在看着确认。
- 放弃：等后台下载正文再跑一次规则（两个事务，邮件会先出现再被移走，崩溃后可能不再跑）。

## 方案

- `catmail-core`：`body::prefetch::ahead` / `Ahead`（取、解析，在 `fetch_new` 的写闭包里 `Ahead::store`：正文、FTS、
  预算、超限暂停）；`body::fetch` 改为按 UID 和大小，行存下之前也能用；`sync::rules` 只留 `arriving` 和新的 `wanted`，删去
  `words_found`、`WordsAsked`、`found_rows`。
- `catmail-store`：`Rules::run` 不再收服务器的答复（`WordsFound` 只给预览和应用用）。
- `catmail-proto`：删去 `uid_search_text_in` 和按 UID 限定的搜索。
- `catmail-types`：`asks_words` 改名 `reads_bodies`，加 `fits_size`。
- 文档：`rules.md` 的"到达时先取正文"一节，`bodies.md` 的新邮件，`architecture.md` 的索引。
- 测试：`tests/sync.rs` 新增三个：服务器不能按文字搜（Coremail）时中文词、"不包含"照样生效且不发 SEARCH；服务器拒绝一封的
  正文时"不包含"不动它；超限时邮件照样存下、同步失败、预取暂停。store 的规则测试改为按存下的正文匹配；types 测 `fits_size`。
