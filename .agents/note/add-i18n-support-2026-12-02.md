# 为桌面端增加国际化（i18n）支持

- 日期：2026-12-02
- 类型：功能

## 背景

桌面端（`catmail-frontend` 与 `catmail-gui`）此前的所有界面文案、日期与时间格式、系统菜单、托盘与通知均为硬编码英文。需要支持英文、简体中文、繁体中文和日语四种语言，默认自动跟随系统语言，同时允许用户在设置中主动切换并立即生效。

## 决策

- **文案属于 GUI，模型层只给出"说什么"**：`catmail-frontend` 不持有任何语言目录，也不知道当前语言。所有用户可见文案以 `i18n::Text` 返回：`Text::Key(key, args)`（翻译键加 `%{name}` 参数，参数本身也可以是 `Text`，如月份名、文件夹角色）或 `Text::Plain`（主题、人名、服务器返回的错误等原样显示的内容）。前端单元测试断言键与参数，而不是英文字符串。日期与时间也是目录里的模板（`format.time_12h`、`format.day_same_year`、`month.N`、`weekday.*` 等），24 小时制直接给出 `Plain`。
- **翻译使用 nsh 自带的 i18n**：四份目录 `crates/catmail-gui/locales/{en,zh-Hans,zh-Hant,ja}.json` 由 `include_str!` 编进 `catmail-gui`，通过应用根的 `Root::translations` 交给 nsh；`set_locale` 应用 Settings › General 的选择（以及调试环境变量 `CATMAIL_GUI_LANGUAGE`），`Language::System` 时由 nsh 按系统语言列表选取。nsh 从 `zh-TW` 回退到 `zh`（简体），因此繁体目录另以 `zh-TW` / `zh-HK` / `zh-MO` 登记（这些地区来自 `Locale::TRADITIONAL_REGIONS`，与解析系统语言共用）。
- **渲染与订阅**：`shell::i18n` 的 `t` / `tf` / `text` 与 nsh 的 `t!` 一样调用 `nsh_core::i18n::translate`，在视图或 `effect` 中读取即订阅语言变化，所有窗口、托盘、macOS 菜单栏（含 nsh 内置菜单项）即时更新；`live(text)` 给视图一个随语言重新渲染的闭包。点击处理、异步任务、对话框与系统通知用不订阅的 `t_now` / `tf_now` / `text_now`。`toast::notify` 与 `toast::report` 直接接受 `Text`。
- **范围限定在桌面端**：`catmail-cli`、`catmail-core` 与 `catmail-types` 保持英文不变；发信引文行（"On … wrote"）保持原样。

## 方案

- **`catmail-frontend`**：
  - 新增 `src/i18n.rs`：`Text`（`key` / `arg`）、`folder_role`、`forward_field`、`Locale`（标签与自称）、`Language`（`System` 或固定语言，序列化为 `"system"` 或 BCP 47 标签）。
  - `settings::Settings` 新增 `language: Language`（默认 `Language::System`）；`format`、`settings`、`mailbox`、`composer`、`outbox`、`login`、`new_mail`、`system::tray` 与 `system::update` 的文案改为返回 `Text`。`Clock` 与 `Calendar` 不再携带语言。
- **`catmail-gui` 与打包**：
  - 新增 `locales/*.json` 与 `src/shell/i18n.rs`（目录注册、`apply`、渲染函数，以及目录键集合与占位符一致性测试），在 `shell/app.rs` 接入启动与设置跟随；Settings › General 增加 Language 下拉菜单（跟随系统 / English / 简体中文 / 繁體中文 / 日本語）。
  - 本地化主窗口、读信区、写信窗口、登录页、设置对话框、表单/确认弹窗、托盘、新邮件通知（渲染为 `system::new_mail::Shown` 后交给平台）、更新提示与 macOS 菜单栏。
  - 在 `packaging/macos/Info.plist` 中添加 `CFBundleLocalizations`。
  - 在 `src/tests/settings.rs` 新增无头 GUI 测试，覆盖设置中实时切换语言及启动时自动跟随系统语言（`ja-JP`、`zh-Hant-TW`）。
- **验证**：
  - `cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` 与 `cargo test -p catmail-frontend -p catmail-gui` 通过。
