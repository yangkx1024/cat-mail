# 美化项目网站视觉与首页布局

- 日期：2026-12-03
- 类型：功能

## 背景

`project-website` 分支初版直接沿用了 Starlight 的默认模板、亮蓝强调色和彩色 `<CardGrid>`，与 catmail 应用图标的暖纸色信封/橘色猫爪/深松石色调格格不入；首页也没有顶栏导航、应用预览和页脚（导致首页缺少直达使用指南与隐私政策的入口，且底部残留「Edit page」）。

## 决策

- **从应用图标派生配色**：不再使用默认亮蓝。浅色模式以暖白信封（`#faf7f2`）和橘红猫爪（`#c25629`）为主；深色模式采用暗色图标同系的深松石暗底（`#111615` / `#18201e`）配暖橘强调色（`#e5865a`）。导航栏与 Hero 图标改用 `catmail-light.svg` / `catmail-dark.svg` 随站点 `data-theme` 切换。
- **不新增外部依赖或第三方字体**：保持零外部网络请求（符合隐私政策声明）与 `npm audit` 零漏洞，使用系统字体栈与纯 Astro 组件。
- **覆写 Starlight 的 `Header`、`Hero`、`Footer` 并自定义首页与下载页组件**：保留 Starlight 的文档侧栏、Pagefind 站内搜索、多语言路由和 sitemap，同时让首页与下载页摆脱默认文档模板的生硬外观，并在首页顶栏和页脚提供直达隐私政策的链接（满足 Google OAuth 审核需要）。

## 方案

- 主题与排版：[theme.css](../../website/src/styles/theme.css)、[astro.config.mjs](../../website/astro.config.mjs) 重做浅/深色配色、毛玻璃顶栏、圆角侧栏高亮、表格与代码块样式（修复复制按钮遮挡代码的问题）；英文页字体栈将拉丁字体置于中文字体之前，避免 smartypants 生成的英文撇号回退成全角中文标点。
- 组件覆写与页面：新增 [Header.astro](../../website/src/components/Header.astro)（桌面主导航与移动端首页快捷入口）、[ThemeSelect.astro](../../website/src/components/ThemeSelect.astro) 与 [LanguageSelect.astro](../../website/src/components/LanguageSelect.astro)（以自定义下拉菜单替代浏览器原生 `<select>`，统一浅/深色弹出面板与选中态）、[Pagination.astro](../../website/src/components/Pagination.astro)（替代 Starlight 粗重的上下页卡片）、[Footer.astro](../../website/src/components/Footer.astro)（首页多栏页脚、文档页保留编辑与翻页）、[Hero.astro](../../website/src/components/Hero.astro)、[AppPreview.astro](../../website/src/components/AppPreview.astro)（使用本地 `catmail-gui` 在临时数据目录下构造样本数据并实拍的 2× 截图，按语言与深浅色切换，构建时经 Astro 转为 WebP）、[Landing.astro](../../website/src/components/Landing.astro)（核心特性网格、CLI + MCP 双栏展示与平台下载区）和 [DownloadCards.astro](../../website/src/components/DownloadCards.astro)（分平台下载卡片与一键复制 Flatpak 命令）。
- 多语言与文档：新增繁体中文（`/zh-tw/`）与日语（`/ja/`）全站页面与实拍 GUI 截图，与桌面端支持的四种语言（English、简体中文、繁體中文、日本語）一致；精简全站文案，补充 Gmail、iCloud、QQ 邮箱与网易邮箱的应用专用密码／授权码配置指南和快捷链接，并新增四语版使用条款（`/terms/`）接入侧栏与页脚。
- 更新中英文、繁中与日语首页和下载页、[.github/workflows/website.yml](../../.github/workflows/website.yml) 的图标触发路径和 [docs/architecture/packaging.md](../../docs/architecture/packaging.md) 的网站说明。
- 审查后对照代码改正的文案：Windows 更新不在后台下载，要用户点“安装更新”再“重启以更新”（Linux 同样是两个按钮，不是一键）；令牌有“不询问直接发送”一档，所以首页写 MCP 发信“默认”先确认；使用条款里 AI 助手是连到本机的 catmail，不是 catmail 去连它，译文去掉了英文没有的“只会连接”（隐私政策里还有远程图片、更新检查等连接），许可证的免责只针对代码，网站单独声明。下载页的说明文字和徽标改用正文字体，中日文页面的等宽字体栈把中日文回退到无衬线字体，避免中文在等宽字体里被拉开间距。
- 验证：在 `nix develop ..#website` 中运行 `npm run check`（0 错误）、`npm run build`（19 页构建成功）、`npm audit`（0 漏洞），并用无头 Chrome 逐页检查了中英文首页、深浅色模式、下载页、文档页与移动端截图。
