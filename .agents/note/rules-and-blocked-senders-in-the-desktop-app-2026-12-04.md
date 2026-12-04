# 桌面应用里的规则与屏蔽

- 日期：2026-12-04
- 类型：功能

## 背景

规则与屏蔽的引擎、CLI、MCP 已经合入（见 `mail-rules-and-blocked-senders-2026-12-03.md`），第一期还缺 GUI：agent 起草的
规则只能在 `catmail rules apply` 里审核，用户在应用里看不到、也改不了规则和屏蔽列表。

## 决策

- **排序用菜单**（Move up / Move down）而不是拖动：nsh 没有可排序的列表，自己做拖动不值得。
- **入口放在读信区工具栏**（"Filter messages like this"、"Block sender"）：列表的行没有右键菜单，为这两项新加一个
  不划算。"Create rule from search"放在列表的筛选菜单里，只在搜索时出现。
- **预览列在对话框里**（数量加最新三封），不做设计稿里的"Show"：对话框开着时看不到后面的列表。
- **大小是带单位的文本**（`5 MB`），不是数字加两个下拉框：少两个控件，已有规则的字节数原样读回。
- **丢弃草稿不确认**：草稿是 agent 的，可以再起草；删除规则、屏蔽发件人才确认。
- **草稿在审核时被改**：Apply 带着看到的修订号，冲突时重新读出草稿、换掉对话框的内容并说明，不替用户生效没看过的版本。
- **模型的位置**：表单和措辞放在 `catmail_frontend::mailbox::rules`，不放 `settings`：对话框、读信区和设置页都用它。
  GUI 里规则的状态和对话框放在 `windows/rules/`：主窗口和设置页都要用，放在 `mailbox/` 会让 `windows` 反过来依赖
  `mailbox`。
- **"Also apply"只对看到的预览有效**：条件或账户一变就取消勾选，新预览回来前不提供。
- **审核时先对修订号再校验表单**：草稿的文件夹被删后旧表单过不了校验，否则看不到"草稿已变"。
- **账户不提供的动作，已选的可以取消**：否则丢了 Junk 文件夹的规则在 GUI 里修不了。
- 表单对外只给"勾选框"（`Check`）和"文件夹的选项"（`Offers::choices`）两个接口，不露出字段：互斥规则留在模型里。

## 方案

- `catmail-frontend`：`mailbox/rules.rs`（`RuleForm`、`Offers`、`Review`、`Proposals`、各处的措辞、确认文案），
  `mailbox/folders.rs` 的 `check_rule` / `can_run` / `rule_actions` / `rule_targets`（都调引擎的函数），
  `mailbox/commands.rs` 的 `block_sender`。
- `catmail-gui`：`windows/rules/mod.rs`（窗口读到的规则和屏蔽列表，跟着 `RulesChanged`、`BlockedChanged`、
  `FoldersChanged`、`AccountRemoved` 重读；新草稿的 toast）、`windows/rules/dialog.rs`（对话框）、
  `windows/settings/rules.rs`（设置页）、`mailbox/rules.rs`（从邮件和搜索出发的命令）；读信区工具栏和屏蔽提示、
  筛选菜单、侧栏的草稿计数；`toast.rs` 的通知可以带一个按钮；设置对话框能从外面打开到指定的一页。
- `catmail-types` 的 `RuleCriteria::from_search`：搜索里的几个 `from:` / `to:` 合成一个备选项（都要匹配），原来用逗号
  连接成了"任一"，范围比搜索宽。
- `form::modal` 的外框不高过窗口，规则对话框的表单主体在里面滚动。
- 四种语言的文案（`locales/*.json`）。
- 验证：`catmail-frontend` 的单元测试（表单的互斥、大小的解析、摘要、草稿对照、屏蔽匹配）；`catmail-gui` 的
  `src/tests/rules.rs`（在设置里新建并应用到收件箱、开关与删除、审核时草稿被改后重新读出再 Apply、丢弃草稿、
  从邮件新建、读信区屏蔽与取消、设置里屏蔽地址、改条件后不再应用到收件箱、审核时草稿的文件夹被删、按域屏蔽的提示）。
