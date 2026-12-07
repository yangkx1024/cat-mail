# 加密的备份只试一次口令，恢复和备份的对话框改成可以 await

- 日期：2026-12-06
- 类型：重构

## 背景

两个 issue，改的是同一段流程（`windows/backup.rs` 的口令提示）：

- #488：恢复加密的备份，scrypt（work factor 18：约一秒、256 MB）跑两遍。`backup::inspect` 读清单一遍，确认后
  暂存又一遍，口令和结果都一样。GUI 是"试口令的次数 + 1"，CLI 是 2。
- #490：问口令的单行对话框（`form::name_dialog`）要每个带 Restore 的页面自己挂，漏挂就没有提示、流程永远等不到
  回答、按钮一直灰着；取消靠 `NameRequest` 的回调被丢弃来传达，多留一份克隆就成了卡死。

## 决策

- **口令只有一个入口**：`backup::unlock(file, 口令)` 交出不透明的 `backup::Key`（文件密钥），`inspect`、`check`、
  `stage_restore`、`restore` 都收 `Option<Key>`。没采用 issue 里"`inspect` 顺带返回句柄"：`check` 和不看清单的
  调用方还得另有收口令的路。
- 确认之前留在内存里的是文件密钥而不是口令：它只开这一份文件。
- 第二次打开仍然校验头部的 MAC（键由文件密钥派生，不需要 scrypt）；密钥不是这个文件的报 `Error::Backup`
  （"changed since"），不报口令错。
- CLI 带 `--replace` 时跳过 `inspect` 没有单独做：改完只剩一次 scrypt，多读一遍清单不值得分支。
- 对话框挂到窗口根上（`toast::toasts` 之前），层叠顺序和原来一样：它们本来就是 `mailbox()` 里最后几个。
- 备份的选项对话框也改成 await 的形状（issue 里的待定项）：`back_up` 成了一个任务，`Working` 只在末尾清一次。
- 名字对话框开着时再问：前一个明确按放弃回答，而不是悄悄丢掉。

## 方案

- `catmail-core` `client/backup/age.rs`：`Reader::new` 拆成 `unlock`（读头部、scrypt、解出 `FileKey`）和
  `Reader::new(input, &FileKey)`（读头部、验 MAC、读内容）；头部解析抽成 `Header`。
- `client/backup/mod.rs`：`Key`、`unlock`；`inspect` / `open` 收 `Option<&Key>`。`restore.rs`、`builder.rs`、
  `client/mod.rs` 的签名跟着改。
- `catmail-cli` `cmd/backup.rs`：`passphrase_of` 换成 `key_of`，问完当场 `unlock`。
- `catmail-gui` `form.rs`：`NameRequest<T = ()>`，`asked_name` 返回 `Future<Output = Option<T>>`；对话框的状态里
  带一个"放弃"的回调，取消和被顶掉时明确调用。`windows/backup.rs`：`key_of` 用它，不再有 channel 和 `RefCell`；
  `options` / `save` 改成 async。`mailbox/mod.rs`：三个对话框挂在 `window()` 的根上，`failed()` 和 `mailbox()`
  里的去掉。
- 测试：`age.rs` 的 `a_key_opens_the_file_it_came_out_of_and_no_other`；core 的 lifecycle 测试改用 `unlock`，加上
  没给密钥、文件被重写后拿旧密钥、给没加密的文件口令三种；GUI 的
  `asks_for_the_passphrase_over_mail_data_that_cannot_be_opened`（库打不开的那一页问口令、取消后按钮可用）。
- 文档：`docs/architecture/backup.md`、`gui.md`。
