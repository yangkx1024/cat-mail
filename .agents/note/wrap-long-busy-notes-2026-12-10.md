# 长的等待提示在容器内换行

- 日期：2026-12-10
- 类型：修复

## 背景

issue #505：重新登录 Gmail 的弹窗里，"Continue in your browser: sign in to Google there, and come back." 这行提示不换行，越过弹窗右边缘，被窗口截断。

## 决策

问题在共用的 `busy_note`（转圈图标加一行文字的横排）：nsh 的 flex 子项默认不收缩（同 React Native），文字按一整行的宽度排版，横排比弹窗还宽。给文字加 `flex_shrink(1.0)` 即可让它收窄到容器宽度并换行，不需要再加 `min_w(0)`（文字的最小内容宽度是最长的单词）。改在 `busy_note` 而不是重新登录弹窗里，登录窗口的等待页和阅读器的加载提示也用它，同样受益。

## 方案

- `crates/catmail-gui/src/buttons.rs`：`busy_note` 的文字可以收缩。
- `crates/catmail-gui/src/tests/sign_in.rs`：`signs_in_again_once_the_sign_in_ended` 在等待浏览器登录时检查提示的右边缘不超过弹窗按钮的右边缘；修复前失败（966 > 839）。
