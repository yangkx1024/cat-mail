# 网站补充首页标题、分享图、结构化数据和 robots.txt

- 日期：2026-12-03
- 类型：功能

## 背景

网站上线后检查搜索相关的基础：sitemap、canonical、hreflang、description 都有，但有四处不足：

- 首页标题是 `catmail | catmail`（Starlight 用“页面标题 | 站名”，首页的标题就是站名），四种语言都一样，搜索结果里没有一个关键词。
- 线上的 `robots.txt` 是 Cloudflare 托管的那段内容信号说明，全是注释，没有 `Sitemap:`。
- 没有 `og:image`：链接贴到社交网站和聊天软件里没有预览图。
- 没有结构化数据。

## 决策

- 标题写在各语言 `index.mdx` 的 frontmatter `head` 里，不放进组件：文案跟着各语言的页面走。`title` 保持 `catmail`。
- 分享图由 `getImage` 在构建时从首页截图裁出：截图上方 1200×630（社交网站裁成 1.91:1），每种语言用自己的截图。没有另存一份 PNG，也没有为合成图片加 `sharp` 依赖，截图更新时分享图跟着变。
- 分享图、首页的 `og:title`/`og:type`、JSON-LD 都放在 Starlight 的 `routeMiddleware`（`src/routeData.ts`）里，不覆写 `Head` 组件。首页按路径判断（由 `locales.mjs` 生成）：404 页也用 `splash` 模板，按模板判断会把 404 当成首页。
- JSON-LD 用 `SoftwareApplication`：免费、三个系统、双许可证、仓库地址。不写作者，不写版本号（第 3 步决定不在网站上显示版本）。Google 的软件富结果需要评分，这里不会出星级，作用是让搜索引擎知道这是一个什么应用。

## 方案

- `website/src/content/docs/{,zh-cn/,zh-tw/,ja/}index.mdx`：frontmatter 加 `head` 的 `<title>`。
- `website/src/routeData.ts`、`astro.config.mjs` 的 `routeMiddleware`：分享图（`og:image`、尺寸、`twitter:image`），首页的 `og:title`、`og:type: website` 和 JSON-LD。
- `website/public/robots.txt`：允许全部，指向 `sitemap-index.xml`。
- `docs/architecture/packaging.md`：网站一节记下这些；下载页不显示版本号改成已定。
- 验证：`npm run check` 0 错误，`astro build --force` 61 页。四个首页的标题、`og:title`、`og:type`、分享图和 JSON-LD 都正确，404 页和其他页没有 JSON-LD。看过中文的分享图。
