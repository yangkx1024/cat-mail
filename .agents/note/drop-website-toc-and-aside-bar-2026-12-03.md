# 网站文档页去掉“本页内容”和提示框竖条

- 日期：2026-12-03
- 类型：功能

## 背景

文档页右侧有 Starlight 的“本页内容”目录栏，正文因此偏左、比下载页窄，两种页面看起来不一致。快速上手里的“注意”提示框左边还有一条强调色竖条，和网站其他卡片式的框不统一。

## 决策

- 整站关掉目录（Starlight 的 `tableOfContents: false`），不逐页设置：文档都很短，目录没有用处。关掉后文档页的正文和下载页一样居中、同宽，移动端顶部的目录下拉也一起去掉。
- 提示框改成四边同色细边框加浅底色，和下载页的卡片一致；标题和图标仍用强调色。

## 方案

- `website/astro.config.mjs`：加 `tableOfContents: false`；四种语言的 `download.mdx` 删掉各自的 `tableOfContents: false`。
- `website/src/styles/theme.css`：`.starlight-aside` 改为四边 `--cm-border` 边框，去掉左侧 3px 强调色竖条。
- 验证：`npm run check` 0 错误，`astro build --force` 构建通过；用无头 Chrome 对比了中文快速上手页和下载页。
