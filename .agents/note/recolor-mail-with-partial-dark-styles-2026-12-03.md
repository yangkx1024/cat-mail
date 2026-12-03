# 自带少量深色样式的邮件也改色

- 日期：2026-12-03
- 类型：修复

## 背景

深色主题下，box by Simular 的一封通知（经 Resend 发出）正文几乎看不见：页面是深色，正文却还是 `#141414`。
邮件的样式表里只有一条 `@media (prefers-color-scheme: dark){li::marker{color:#c4c4c4}}`，正文颜色全写在
`style` 属性里。按 2026-10-29 的设计（`recolor-light-mail-for-dark-themes`），只要有自己的深色样式就整封不改色、
页面仍是深色；可这条规则只管列表圆点，何况样式表本来就压不过 `style` 属性。只有 `color-scheme: light dark`
而没有深色规则的邮件也一样。

## 决策

- 有自己深色样式的邮件照常改色，只保留 `prefers-color-scheme: dark` 块里的颜色。真正适配深色的邮件，深色规则
  一般带 `!important` 或排在后面，仍会盖过改出来的颜色，效果和原来一样；零星几条的，其余颜色也被改好。
- 放弃收紧"算不算适配深色"的判断（忽略 `::marker`、要求设了正文色或背景等）：清单写不全，换个写法又漏。
- 深色块里的 `var()` 仍然算"颜色来自变量"，整封按原样显示（codex 评审指出）：比如深色块里 `background:var(--bg)`
  取白色，改了外面的文字就成了白底浅字。

## 方案

- `catmail-html/src/css.rs`：`Sheet` / `Declarations` / `Css` 加 `keep_colors`，进入深色媒体块时置上；颜色不搬，
  但仍按属性认颜色、记 `var()`。
- `catmail-html/src/sanitize.rs`：`clean_for` 不再因 `adapts_to_dark` 跳过改色；`adapts_to_dark` 只在颜色来自
  变量、按原样显示时决定页面深浅。
- 文档：`docs/architecture/bodies.md`。
- 验证：`recolors_what_a_messages_own_dark_styles_leave`（这封通知的精简版、只有 `color-scheme` 的、深色块里用
  `var()` 的），`leaves_the_colors_of_a_messages_own_dark_styles`（嵌套的深色块不改、浅色块照改、深色块里的
  `var()` 被发现）；改了两处断言旧行为的测试。用这封邮件入库的 HTML 实跑：正文变为 `#c7c9cf`，页脚 `#9c9ea4`，
  圆点保留 `#c4c4c4`，绿色按钮按普通邮件压暗。
