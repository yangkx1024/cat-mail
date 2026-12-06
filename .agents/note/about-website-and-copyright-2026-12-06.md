# About 加网站链接和版权

- 日期：2026-12-06
- 类型：功能

## 背景

- 设置 › About 只有仓库地址，没有项目网站，也没有版权信息。

## 决策

- 网站地址写进 workspace 的 `homepage`，作者写进 `authors`，GUI 读 `CARGO_PKG_HOMEPAGE` / `CARGO_PKG_AUTHORS`，
  和仓库地址一样不在代码里再写一份。
- 网站按钮放在仓库按钮前面，同一行（窄时换行），样式一样（带外链图标、去掉 `https://` 的地址）。
- 版权放在最下面一行，小字、弱化颜色：`Copyright © 2026 Kexuan Yang`。年份和 `LICENSE-MIT` 一致，写死；
  各语言不翻译，不加 i18n 键。

## 方案

- `Cargo.toml`：`authors`、`homepage`；`catmail-gui` 继承。
- `windows/settings/about.rs`：`link_button` 给网站和仓库共用；`COPYRIGHT` 常量。
- 测试：`tests/settings.rs` 的 `about_shows_the_version_and_opens_the_website_and_the_repository`。
