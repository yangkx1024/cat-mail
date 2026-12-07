# 网站增加 llms.txt、扩展结构化数据与实体/FAQ 增强

- 日期：2026-12-07
- 类型：功能

## 背景

面向 AI 回答引擎（AEO）检查 `catmail.yangkx.net` 时发现四处短板：

- 网站没有 `/llms.txt` 和 `/llms-full.txt`，AI 智能体与回答引擎无法一次性读取无噪音的纯文本索引或完整文档。
- `src/routeData.ts` 仅在首页注入了基础版 `SoftwareApplication` JSON-LD，缺少 `SoftwareSourceCode`（编程语言、代码仓库）、`featureList`、`softwareHelp`，且常见问题页和指南页没有 `FAQPage`、`TechArticle`、`BreadcrumbList`。
- 首页刻意回避了 `Rust`、`non-Electron`、`GTK 4 / AppKit / Win32`、`SQLite` 等高频检索实体词，且 `catmail` 与多所大学的校园邮箱系统重名，需要更清晰的实体描述。
- 常见问题页原先只有排障条目，缺少选型阶段的高频问答（是否使用 Electron、支持哪些邮箱、能否接入 Claude Code / Codex / Cursor、离线 CJK 搜索、是否包含日历/PGP）。

## 决策

- `/llms.txt` 与 `/llms-full.txt` 使用 Astro 静态端点（`src/pages/llms.txt.ts`、`src/pages/llms-full.txt.ts`）在构建时从 `docs` 集合直接生成，不在 `public/` 下手工维护副本，避免文档改动后漂移；同时展开首页 `landing` 和下载页 `downloads` frontmatter，并把站内相对链接改写为绝对 URL。
- 结构化数据继续集中放在 `src/routeData.ts`，不覆写 Starlight 的 `Head` 组件，也不引入新 npm 依赖；沿用此前约定，不写 `author` 和版本号，404 页不输出任何 JSON-LD。首页的 `featureList` 直接从各语言当页的 `landing.features.items` 提取，`FAQPage` 的问答直接从各语言 `guides/faq.md` 正文提取，确保与页面可见内容完全一致且不把多语言文案硬编码进组件。
- 首页与 FAQ 保持四种语言（`en`、`zh-cn`、`zh-tw`、`ja`）同步，中文与日文段落保持单行。

## 方案

- 新增 `website/src/lib/llms.ts`、`website/src/pages/llms.txt.ts`、`website/src/pages/llms-full.txt.ts`，构建输出 `/llms.txt` 与 `/llms-full.txt`。
- 更新 `website/src/routeData.ts`：全站 `<head>` 增加 `<link rel="alternate" type="text/plain" href="/llms.txt" title="LLMs.txt">`；首页升级为 `["SoftwareApplication", "SoftwareSourceCode"]` 并补全 `alternateName`、`programmingLanguage`、`codeRepository`、`isAccessibleForFree`、`softwareHelp`、`releaseNotes`、`screenshot`、`featureList`；文档页增加 `BreadcrumbList`，FAQ 页自动提取 `FAQPage`，安装与指南页注入 `TechArticle`。
- 同步更新 `website/src/content/docs/{,zh-cn/,zh-tw/,ja/}index.mdx`（补齐 `Rust`、`Electron`、`GTK 4 / AppKit / Win32`、`SQLite` 等核心实体词）与 `website/src/content/docs/{,zh-cn/,zh-tw/,ja/}guides/faq.md`（新增 5 条选型问答）。
- 更新 `docs/architecture/packaging.md` 的“网站”一节。
- 验证：通过 `nix develop ..#website -c npm run check` 与 `nix develop ..#website -c npm run build`，并抽查 `dist/llms.txt`、`dist/llms-full.txt`、四语首页、FAQ 页、指南页与 `404.html` 中的 JSON-LD 与链接输出。
