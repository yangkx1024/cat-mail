# 确认和提示改用应用自己的对话框，通知显示在最上层的对话框里

- 日期：2026-12-08
- 类型：修复

## 背景

- 从设置里发起的确认（删除规则、移除账户、移除 MCP 令牌、恢复备份……）在 Linux 上被设置对话框盖住，看不到也
  点不到，像是卡住了；nsh 自己画的对话框（备份选项、口令框）没有这个问题。所有确认和提示都走 `form::confirmed` /
  `told`，它们用的是 nsh 的 `alert_dialog`，也就是系统原生的 alert，样式也和应用其余部分不一致。
- 备份与恢复时碰到过同一个问题，当时的绕法是选定文件后关掉设置对话框（`backup::back_up` / `restore` 的 `chosen`
  回调）。那次还有另一半：备份完成的通知被设置盖住一半。这是 nsh 的 overlay 只显示在它所在的根视图（窗口或包着它
  的 dialog）之上：挂在窗口根上的通知会被任何对话框盖住，设置里各页报错的通知也一样看不见。

## 决策

- 确认和提示改成应用自己的对话框，挂在每个窗口的根上、其他对话框之后（`form::window_layers`），从设置发起时层叠
  在设置之上。保留 `confirmed` / `told` / `confirm_then` 的形状（可以 await），多传一个窗口；窗口关掉时回答是取消，
  `told` 照常结束（恢复的根任务在等它，关掉窗口也要重启）。一次一个，开着时再问，前一个按取消回答，和名字对话框一样。
- 按 nsh 的设计规范：无障碍角色 alert dialog、名字是标题；破坏性的动作用危险色填充的按钮，打开时焦点在 Cancel
  （提示框在唯一的按钮上）。主题里没有危险色上的文字色（终端配色导入的主题只有红色），所以按对比度在主题的
  背景色和前景色里挑（`shell::theme::destructive_foreground`）。先写成固定的白字，截图发现默认深色主题的危险色是
  浅红（#FFA198），白字只有约 2:1，改成按对比度挑，并加了测试。也试过映射成主题 token，内置主题没有这个键。
- 通知跟着最上层的对话框：`form::modal` 和 picker 登记到窗口的对话框栈（取代原来的计数），每个对话框带一份通知，
  只有栈顶的显示，栈空时显示窗口根上的那份。考虑过只给设置对话框加一份，但其他对话框（规则、写信窗口的链接框）
  也有同样的问题。通知栈的悬停状态改成窗口根作用域里建一次，不随某个对话框销毁（计时任务一直在读它）。
- 文件选择、保存对话框仍是系统的：portal 的文件选择器是独立窗口，不受影响，也没有自己画的必要。
- 去掉 `chosen` 回调：设置一直开着，确认、进度、完成的通知都显示在它上面。

## 方案

- `form.rs`：`OpenDialogs` 改成对话框栈；所有对话框共用一个外框（`modal`，picker 用 `dialog_frame`），外框登记到
  栈里并带上这一层的通知；窗口根上的 `window_layers`（问答对话框和通知）；问答对话框 `Asking` /
  `confirmed(w, …)` / `told(w, …)`，再问时一次换掉前一个并按取消回答；按钮的外观抽成 `Look`
  （Plain、Primary、Destructive），`form_button` 不变。
- `toast.rs`：`toasts(w, shown)`，悬停状态一个窗口一份；通知上的按钮先读 id 再执行（按钮打开对话框时通知栈搬进
  对话框，原来的那份已经销毁，规则草稿的两个测试因此 panic 过）。
- `mailbox/mod.rs`、`windows/composer/view.rs` 挂 `window_layers`；写信窗口的键改用 `keys_without_dialog`
  （和主窗口一样），对话框开着时 Escape 归对话框，Ctrl+Enter 也不会在确认框后面把信发出去；picker 用
  `dialog_frame`。通知栈只在有通知时才建。
- `windows/backup.rs`、`settings/mod.rs`、`login.rs`、`mailbox/mod.rs`：去掉 `chosen`。
- 测试：`tests/mod.rs` 加 `asked` / `answer`（按 `role:alertdialog` 找），原来用 `on_dialog` / `answer_dialog`
  回答原生对话框的测试都改成按应用里的按钮。新加 `asks_over_the_settings_before_restoring_from_them`（从设置恢复，
  确认是最上层：Escape 关掉它，设置还开着）、`asks_in_the_composer_before_discarding_it`（写信窗口里 Escape 只关
  确认）。`backs_up_from_the_settings` 改为断言设置还开着、完成的通知在对话框里。
  `a_restore_agreed_to_goes_on_when_its_window_is_closed` 改成在"设置没能恢复"的提示开着时关窗口：headless 的
  press 会等应用空闲，恢复在关窗口前就已做完，原来的"恢复进行中关窗口"在应用内对话框下没法稳定复现；现在测的是
  提示随窗口关掉后照样重启。
- 文档：`docs/architecture/gui.md`（对话框栈、通知、确认对话框、备份不再关设置）、`folders.md`、`ROADMAP.md`。
- 手动检查：无头 sway 里用临时的启动钩子（检查完已删掉）打开设置，再弹出确认和一条报错通知，浅色、深色各截一张：
  确认在设置之上、样式和应用一致，通知在两层对话框之上、不被压暗。同一轮里同时出现的两个对话框里设置在上
  （nsh 按出现的先后叠，不按树里的位置），实际流程里确认总是从已经开着的对话框里发起，不受影响。
- 整理（/simplify 之后）：名字对话框、备份选项对话框、确认对话框原来各写了一遍"窗口里开一个、等一次回答、被顶掉或
  窗口关掉就算放弃"，抽成 `form::Request` / `ask` / `answer` / `asking` / `asked`。三处原来的差异这样统一：回答一律
  是 `Option`，放弃（取消、被顶掉、窗口关掉）是 `None`；确认框的回答是 `()`，`confirmed` 看有没有回答；名字
  对话框的值由包装后的请求在成功时存下，对话框只回答"成功了"，原来的 `given_up` 回调不要了。加了单元测试
  `a_request_is_answered_once_and_given_up_when_replaced_or_cancelled`。
- 评审后补的五处（都是这次改动带来的，各有一个没修时失败的测试）：
  - 悬停的通知栈随对话框开关搬走时收不到指针离开，共用的 `ToastStackState` 一直是"展开"，通知从此不消失。
    改成窗口里一个 bool，用 `on_expanded_change` 更新，每建一份通知栈清一次
    （`a_note_hovered_in_the_settings_still_expires_after_they_close`）。
  - 危险色上的字：量了全部 11 个内置主题，Nord（3.05）、Solarized Dark（3.26）、Gruvbox Dark 和 Solarized Light
    （4.29）不到 4.5:1，主题色都不够时改用黑或白；测试改成遍历内置主题。
  - 原生 alert 是模态的，应用内的提问开着时主窗口的快捷键还在，Ctrl+, 会把设置盖在问题上。加
    `form::keys_unless_asked` 包住主窗口的快捷键（`folders_are_made_renamed_and_deleted_from_the_sidebar` 里加了断言）。
  - 通知在对话框里能按了，规则编辑器开着时按草稿通知的 Review 会顶掉未保存的规则。改成等编辑器关上再打开审核，
    同一份草稿已在审核就不动（`a_draft_reviewed_from_its_note_waits_for_the_rule_being_made`）。
  - 说明放进可以收缩的滚动区，标题和按钮不收缩：窗口太矮时恢复确认的按钮不再被挤出窗口
    （`a_restore_question_keeps_its_buttons_in_a_short_window`，200pt 高）。
- CI（Windows）上 `says_that_the_settings_of_a_backup_could_not_be_written_and_starts_again` 失败过一次：
  `AlreadyRunning`。应用退出后引擎在单独的线程里关（`MailClient::shut_down` 不等它），数据目录的锁可能比应用晚
  放开，测试紧接着在同一目录开客户端就撞上。main 上已有的竞争，改用应用内按钮后时序变了才碰到。测试里的
  `open_client` 改成锁被占着时重试，最多等 `WAIT`；退出后重开的测试（恢复后重启、退出后读草稿）都走它。
