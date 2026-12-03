# 去掉文字大小的设置

- 日期：2026-12-03
- 类型：重构

## 背景

Settings › Appearance 的文字大小和 Ctrl + / Ctrl − / Ctrl 0 只改 `settings.json` 里的值，界面不跟着变：
迁到 nsh 的 `run_app` 以后，nsh 只在嵌入的 `AppView` 上有 `set_font_scale`，`run_app` 不把视图交给应用。
留着一个不生效的设置只会让人困惑。

## 决策

- 整个去掉：设置项、快捷键、`Settings::text_size` 和挑选的档位，不留隐藏的值。等 nsh 给 `run_app` 调整字号的办法
  （gui.md「升级 nsh 时核对」记着）再加回来。
- 旧的 `settings.json` 里的 `text_size` 不用处理：写回时把设置合并进读到的对象，不认识的键原样留着，读的时候忽略。

## 方案

- `catmail_frontend::settings`：删掉 `text_size`、`TEXT_SIZES`、`DEFAULT_TEXT_SIZE`、`text_size_label`、
  `stepped_text_size` 和它们的测试；用到 `text_size` 的设置文件测试改用 `dark_theme`、`keep_running`。
- `catmail-gui`：Appearance 去掉文字大小那一行；`settings::bind_keys` 只剩主窗口的 Ctrl+,，写信窗口不再调用；
  删掉 `the_text_size_keys_step_it_and_put_it_back`；四种语言的 `settings.appearance.text_size*`。
- README 的快捷键表、gui.md、testing.md、ROADMAP 跟着改。
