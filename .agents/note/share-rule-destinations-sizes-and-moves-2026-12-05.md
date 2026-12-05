# 规则的去向互斥、大小解析、调整顺序各收成一处

- 日期：2026-12-05
- 类型：重构

## 背景

issue #470（PR #467 的审查）：三处逻辑在前端和 CLI、引擎里各写了一份。

- 去向互斥：表单的 `RuleForm::set` / `move_to` 重述了 `RuleSpec::check` 的表；而且表单按账户模式（`has_labels()`）判断 Gmail，引擎按文件夹（`is_gmail`）。Gmail 账户的文件夹还没同步全时，表单允许"归档 + 标签"，保存时引擎报 `TwoDestinations`。
- 大小：GUI 和 CLI 各有解析和显示。只写数字时 CLI 当字节、GUI 当 MB；CLI 显示没有 GB。
- 调整顺序：GUI 的 `rules::moved` 和 CLI 的 `mv` 都自己拼出整份顺序再调 `reorder_rules`；它要求列出账户全部生效规则，GUI 的列表一旧（比如 MCP 刚加了一条）就失败。

## 决策

- 去向用 `catmail-types` 的 `Destination` 和 `Destination::goes_with`（只有 Gmail 上归档与标签能并存）这一张表：`RuleSpec::check` 用它判冲突，`RuleActions::send_to` 用它清掉不能并存的。只有表单需要 `send_to`；CLI、MCP 照样把用户给的交上去，由引擎检查。
- 表单的 Gmail 判断改成和引擎一样看文件夹（`AccountFolders::are_labels`，即 `is_gmail`），措辞（"标签"还是"文件夹"）也随它，与 `rule_folders` 给出的列表一致。
- 大小：只写数字默认 MB（用户选定），GUI 和 CLI 一样。issue 提议把默认单位作参数，两边一致后不再需要。规则尚未发布，CLI 改默认单位不进 CHANGELOG。
- 顺序：引擎给 `MailClient::move_rule(id, position) -> usize`，取代 `reorder_rules`。超出末尾放到最后并返回实际位置（CLI 用它打印），草稿报 `InvalidInput`。`reorder_rules` 没有别的调用者，删掉。

## 方案

- `catmail-types/src/rule.rs`：`Destination`、`RuleActions::{destinations, send_to}`，`check` 改用它；`parse_size` / `size_text` 移到这里。
- `catmail-frontend/src/mailbox/rules.rs`：`set` / `move_to` 调 `send_to`；`Offers.labels` 取自文件夹；`parse_size` 只包一层空值和错误文案；`moved` 返回新位置。
- `catmail-store/src/ops/rules.rs`：`Rules::move_to` 取代 `reorder`。`catmail-core/src/client/rules.rs`：`move_rule`。
- GUI 设置页的规则菜单和 CLI `rules mv` 改调 `move_rule`；CLI `--larger` / `--smaller` 用共用解析，输出用 `size_text`。
- 测试：`send_to` 后的动作总能过 `check`（标准账户和 Gmail 的每对去向）；大小解析与往返；store 的 `move_to`（前移、越界放最后、别的账户、草稿和不存在的规则）。
