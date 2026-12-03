# 项目网站的骨架

- 日期：2026-12-03
- 类型：功能

## 背景

catmail 需要一个网站：介绍、下载、安装指南、使用文档和隐私政策（#448）。Google 的受限权限审核
（`https://mail.google.com/`）要求首页和隐私政策放在已验证的域名下，Gmail 的 OAuth 登录对所有人开放之前必须有它。
这次是 #448 的第 1 步：网站的骨架和 CI，路由（第 2 步）由用户在 Cloudflare 控制台里配。

## 决策

- **Astro + Starlight，不用 nsh**：nsh 的 web 目标打出的是单页应用，HTML 是空的，由 wasm 里的引擎在浏览器中
  生成 DOM，搜索引擎看不到正文。nsh 自己的官网也是 Astro。
- **放在本仓库的 `website/`**：安装指南和隐私政策描述的是代码的行为，和功能放在同一个 PR 里改。
- **Workers 的静态资源，不用 Pages**：`catmail.yangkx.net` 绑在 R2 上，已发布的 0.1.0、0.1.1 从 `/flatpak/`、`/macos/`、
  `/windows/` 取更新，这三个路径要一直留在 R2。Pages 的自定义域名要占用整个主机名；Worker 可以按路由只接管其余路径。
  路由在控制台里配，不写进 `wrangler.jsonc`。读过 wrangler 4.170 的源码：它只发布配置里列出的路由，控制台里的不会改动。
- **所有页面都用 Starlight 的内容页**（首页用 `splash` 模板），而不是 #448 里写的「首页、下载、隐私政策用 Astro
  页面」：中英两种语言用同一套路由和侧栏，不用自己再写。
- **英文为主，中文在 `/zh-cn/`**：审核员读英文。中文段落不折行：Markdown 的软换行在汉字之间渲染成空格。
- **Node 和 npm**（flake 里单独的 `website` shell），不用 Bun：wrangler 需要 Node，Dependabot 对 npm 的 lockfile 支持最好。
- **`ws` 用 `overrides` 升到 8.23.1**：wrangler 4.170 的 miniflare 锁定 `ws@8.21.0`（GHSA-37g9-w4hg-h9qr，高危）。
  它只在本地开发服务器里用，但 CI 里要跑 `npm audit`，升级比忽略好。
- README 的「安装」一节先不删，等网站上线（第 2 步）后再改成链接。

## 方案

- `website/`：`astro.config.mjs`（站点地址、语言、侧栏、强调色）、`wrangler.jsonc`（只有静态资源、开着 `workers_dev`
  用来预览）、`src/content/docs/` 下的首页、下载、Linux/macOS/Windows 安装、使用指南（快速上手、快捷键、数据存放位置）
  和隐私政策，中英各一份。内容取自 README，隐私政策按代码核对过：会连接哪些地址、日志写些什么、MCP 默认关闭且只监听
  127.0.0.1、Google 的 scope 和 Limited Use 声明。
- CI：新的 `.github/workflows/website.yml`（PR 上 audit、check、build；main 上用 `website` environment 部署），
  `ci.yml`、`audit.yml` 忽略 `website/**`，`nix.yml` 检查 `website` shell，`.github/dependabot.yml` 管 npm 依赖。
- 文档：`docs/architecture/packaging.md` 新增「网站」一节；AGENTS.md 写明怎么构建网站和网站的语言规则。
- 隐私政策的 AI agent 一节按「用户发起、用户授权的传输」来写（MCP 对经 Google 登录的账户同样开放，这是用户的决定）：
  默认关闭、令牌按层级和账户限定、发信逐封确认、正文作为数据交给 agent；开头的概要和 Google 一节也注明了这条例外。
  同时改正 `docs/architecture/oauth.md`：Google 现在的帮助页面里没有「数据只在本机就免 CASA」的说法，按要评估准备；
  另记下 Workspace 开发者政策里关于 MCP 的要求和我们的立场。
- `website/public/.well-known/microsoft-identity-association.json`：Entra 发布者域名的验证文件。wrangler 上传静态资源时
  只跳过 `.assetsignore`、`_redirects`、`_headers`，点开头的 `.well-known/` 照样上传。
- 验证：`npm audit` 0 漏洞，`astro check` 0 错误，`astro build` 生成 19 个页面；用无头 Chromium 截图看过中英文页面和深色模式；
  `nix fmt -- --ci`、`nix flake check`、actionlint 通过。部署要等 `website` environment 有了 secrets 才能在 CI 里验证。
