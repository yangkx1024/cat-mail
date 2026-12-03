# 网站文档代码块改成和下载页一致

- 日期：2026-12-03
- 类型：修复

## 背景

安装文档里的代码块用的是 Expressive Code 的默认样式：`sh` 代码块套着终端窗口框（标题栏和三个圆点）、整行蓝色语法高亮，复制图标压在长命令上，长命令需要横向滚动。下载页的命令则是自己写的一个平的浅底色框，命令自动换行，右侧居中一个写着“复制”的按钮。两边看起来不是同一个网站。

## 决策

- 统一到下载页的样式，而且只保留一套实现：下载页的命令改用 Starlight 的 `<Code>`，和文档里的代码块走同一个 Expressive Code。原来下载页自己写的复制按钮和剪贴板脚本删掉，以后改代码块样式只需改一处。
- 不要语法高亮：网站上的代码块都是一行 shell 命令，高亮没有帮助，反而和下载页不一致。做法是给 Expressive Code 一对没有 token 颜色的主题，颜色取 `theme.css` 里页面自己的底色、正文色和边框色。
- 复制按钮仍用 Expressive Code 的按钮和脚本，用 CSS 把图标换成文字：按钮的 `title` 就是 Starlight 的 `expressiveCode.copyButtonTooltip`，在 `content/i18n` 里改成“复制”等短词，原来的 `cm.copy`、`cm.copied` 也就不需要了。

## 方案

- `website/astro.config.mjs`：`expressiveCode` 设置主题、去掉窗口框（`frame: 'none'`）、长行换行，以及圆角、字号、内边距。
- `website/src/styles/theme.css`：复制按钮的样式（文字、边框、垂直居中、常显）和复制成功提示的颜色；删掉原来给代码块加边框的规则。
- `website/src/components/DownloadCards.astro`：命令改用 `<Code>`，删掉 `.cm-dl-cmd`、`.cm-copy-btn` 和复制脚本。
- `src/content/i18n/*.json`、`content.config.ts`：复制按钮文字改用 Starlight 的 `expressiveCode.*` 键。
- 顺带修正：简体和繁体中文的 Linux 安装页还写着应用内“点一下就能更新并重启”，改成和英文、Windows 页一致的“先点 安装更新，再点 重启以更新”（按钮名取自 app 的翻译）。
- 注意：改了 `expressiveCode` 配置后，Astro 的内容缓存还留着按旧配置渲染的 Markdown，页面会引用一个不存在的样式表，代码块就没有样式。本地要用 `astro build --force` 构建，或者重启开发服务器时加 `--force`；CI 每次都从头构建，不受影响。
- 验证：`npm run check` 0 错误，`astro build --force` 41 页；用无头 Chrome 对比了安装页和下载页的浅色、深色以及中文页面，两边命令的字宽相同。
