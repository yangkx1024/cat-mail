# 网站文案搬回内容，收拾覆写组件

- 日期：2026-12-03
- 类型：重构

## 背景

网站改版后，首页、下载页、页头和页脚的文字都写在 `.astro` 组件里：每个组件各有一个按四种语言分开的对象，`index.mdx` 和 `download.mdx` 几乎是空的。这样一来，改某种语言的文字时，在 `content/docs/` 里找不到这些内容；首页 MCP“每封都会确认”这样的错误，也正是因为四份文案分散在组件里、各写各的。另外还有几处问题：语言列表在 `astro.config.mjs` 和 `lib/i18n.ts` 里各写一遍；为了改样式整个覆写了 Starlight 的 Pagination；两个下拉菜单用了 `role="menu"`，却没有实现菜单要求的方向键导航；浅色主题主按钮和小字的对比度低于 4.5:1。

## 决策

- 段落文案放进各语言页面的 frontmatter（`landing`、`downloads`），在 `content.config.ts` 里用 zod 校验结构，缺字段时构建会失败。没有改成组件嵌套组件（`<Feature>…</Feature>`）的写法：frontmatter 的结构有校验，翻译时也是一段一段对照着改。
- 界面短文字放进 Starlight 的 UI 翻译（`src/content/i18n/<lang>.json`）。主题和语言菜单直接用 Starlight 自带的 `themeSelect.*`、`languageSelect.*`，只在中文里把“自动”改成“跟随系统”。
- 保留自定义的主题和语言下拉菜单（这是改版时有意的设计），但把两者共用的开关逻辑提到 `dropdown.ts`，并改成普通的展开/收起（disclosure）结构：语言链接用 `aria-current` 标出当前语言，主题按钮用 `aria-pressed`。Pagination 不再覆写，改用 `theme.css` 调 Starlight 自己的分页样式（它的样式在 `@layer starlight.core` 里，不分层的规则就能覆盖）。
- 浅色主题强调色从 `#c25629` 加深到 `#b84e23`（白字对比度 4.94），`gray-3` 改成 `#5f6d68`，文字强调色改成 `#a7461d`。

## 方案

- `website/src/content.config.ts`：定义 `landing` 和 `downloads` 两段 frontmatter 的结构，以及站点自己的 UI 字符串；`src/content/i18n/*.json` 存放四种语言的 UI 字符串；`src/lib/locales.mjs` 是唯一的语言列表，`lib/i18n.ts` 只保留路径前缀和换语言用的辅助函数。
- 组件（Landing、Hero、DownloadCards、AppPreview、Header、Footer、ThemeSelect、LanguageSelect）不再带文案，改从 `starlightRoute.entry.data` 和 `Astro.locals.t` 读取；删除 `Pagination.astro`。
- 一起修掉的问题：
  - 首页命令行示例改成 CLI 的真实输出格式（`ls` 表头、`search --json` 外面的 `messages`、`reply` 要加 `--send` 才会发出）。
  - 移动端首页顶栏改为“下载、使用指南”。
  - 截图改成懒加载，这样只会下载当前主题显示的那一张。
  - H2 的分隔线移到 Starlight 的 heading wrapper 上，原来加在行内的 h2 上，线只有文字那么长。
  - 中文、日文页面里的界面名称换成 app 里的译名（使用密码登录、重新登录、设置 › 智能体等）。
  - “自动更新”改成“在应用内更新”。
  - Linux 命令行版的系统要求改回以 glibc 版本为准的写法。
- 首页截图全部重拍（四种语言，深浅色各一张）。原来的截图是直接往 SQLite 写样例数据，再让 app 去连一个只接受连接、从不应答的端口，所以同步一直在转圈；样例里还用了可能真实存在的地址（`alex@gmail.com`），正文写了编造的性能数字。这次改成：用 catmail-testkit 的假 IMAP/SMTP 服务器提供样例邮件，一个是 Gmail 模式（带标签），一个是普通 IMAP；用真实的 `catmail account add` 和 `catmail sync` 把邮件同步下来；运行在独立的 D-Bus 会话里，配一个临时的 gnome-keyring（密码不能为空，否则不会建出 login 钥匙串）；然后在无头 sway（2×）里运行真正的 catmail-gui，用 grim 截图。人名用一看就是化名的名字（Sam Taylor、张三、山田太郎这类），地址全部用 example 保留域名。强调色保留 app 默认主题的蓝色，按 app 实际的样子展示。
- 验证：`npm run check` 0 错误，`npm run build` 41 页。把改动前后两次构建的每一页可见文字做了对比，只有上面列出的预期差异；用无头 Chrome 看了首页、移动端、下载页和文档页（分页、标题线）。
