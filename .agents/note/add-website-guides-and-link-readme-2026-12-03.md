# 网站补充使用指南，README 改为链接

- 日期：2026-12-03
- 类型：功能

## 背景

#448 第 5 步：网站只有快速上手、快捷键和数据存放位置三页，命令行、MCP、设置、主题导入都只写在 README 或架构文档里（中文、面向开发者），也没有常见问题。README 的“使用”一节和网站各写一份安装说明、快捷键和数据目录，已经出现不一致：README 还写着应用内“一键更新并重启”，网站已改成先点“安装更新”、再点“重启以更新”。

## 决策

- 在“使用指南”下新增五页，四种语言各一份：设置、主题、命令行、AI 智能体（MCP）、常见问题。页面顺序按用户的路线排：快速上手、设置、主题、快捷键、命令行、AI 智能体、数据存放位置、常见问题。
- 内容按代码核对，不照搬 README：命令和选项取自 `catmail --help`，Claude Code、Codex 的连接命令取自 `catmail_mcp::connect`，界面名称取自 `catmail-gui/locales` 里各语言的翻译（比如简中的“废纸篓”“智能体”、繁中的“代理程式”“權杖”“佈景主題”），默认值取自 `catmail_frontend::settings`。
- 只写给用户看的事：权限级别、确认发信、限额、远程访问（Tailscale，Cloudflare Tunnel 需要加 Access）。实现细节留在 `docs/architecture/`，命令行页只链到 `cli.md`（README 里）。
- README 的“使用”一节只留指向网站各页的链接，不再写第二份，避免两边越写越不一样；`docs/architecture/packaging.md` 记下这条约定：改了指南里写到的行为，同一个 PR 里改网站。
- MCP 页说明令牌放在配置目录，独立的 `catmail` 和 Flatpak 应用的配置目录不同，所以用 Flatpak 时命令行要通过 `flatpak run --command=catmail` 运行才共用令牌。

## 方案

- `website/src/content/docs/{,zh-cn/,zh-tw/,ja/}guides/`：新增 `settings.md`、`themes.md`、`command-line.md`、`ai-agents.md`、`faq.md`；`keyboard-shortcuts.md`、`data-locations.md` 调整侧栏顺序。
- `README.md`：“使用”一节改成链接列表。
- `docs/architecture/packaging.md`：`releases/latest` 现在由网站下载页链接；网站一节说明安装和使用说明只写在网站上。
- 验证：`npm run check` 0 错误，`astro build --force` 61 页；脚本检查了构建结果里所有站内链接和锚点都存在（只有原有的 404 页语言链接例外）；用无头 Chrome 看了中文的 AI 智能体页。
