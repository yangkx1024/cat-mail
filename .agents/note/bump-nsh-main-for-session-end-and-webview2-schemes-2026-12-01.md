# nsh 升到 main：会话结束问应用、WebView2 的 URL scheme

- 日期：2026-12-01
- 类型：依赖升级

## 背景

我们报给 nsh 的三个问题在 main（`c1df2c52`）上修好了，0.7.2 里还没有：

- longbridge/nsh#3669：Windows、Linux 的会话结束不问应用。Windows 由 #3682 修好（`WM_QUERYENDSESSION` 先答
  不结束、挂上阻止的理由），Linux 由 #3746 修好（会话管理器问应用时 GTK 的 `query-end`，先拿注销的 inhibitor）。
- longbridge/nsh#3748：Windows 的 web view 没有 `url_scheme`，正文的图片都不显示。
- longbridge/nsh#3712：卸载时没有东西删 nsh 登记的 toast 注册；#3714 加了 `--nsh-unregister`。

## 决策

- 会话结束：外壳早已对所有平台设了 `QuitRequestOptions::system`，代码不用改，只改注释和文档里的 ⚠️。
- 图片的 URL 三个平台统一成 `catmail-image://app/<页号>/<路径>`：scheme、固定的主机 `app`、路径。WebView2 带
  authority 注册 scheme（不带的话 Chromium 只给 `<img>` 读），把 `catmail-image:x/y` 读成 `catmail-image://x/y`；
  nsh 的文档也把 `scheme://host/path` 当作各平台原样交给 handler 的写法（gallery 的 `gallery://app/logo`）。页号放在
  路径里，不当主机名：纯数字的主机名 Chromium 会当成 IPv4 地址改写。
  代价：路径不再是不透明的，只有 `.` 或 `..` 的 Content-ID（RFC 2392 里不合法）会被当成点段去掉，那张图不显示，
  请求解析不出来就丢掉；别的 Content-ID 里的 `/` 都编码了，出不了自己那一段。
- 卸载照旧自己删 toast 的注册：nsh 只在 `run_app` 带着 `--nsh-unregister` 启动时删，Velopack 的卸载钩子在
  `main` 里、`run_app` 之前跑；从钩子再启动一次应用又要过单实例和装下载好的更新。类 id 从 `CustomActivator` 读。

## 方案

- `Cargo.toml`、`Cargo.lock`（只动了 nsh 的 crate）；vendored 的 nsh skills 换成这个 commit 的。
- `catmail-frontend` 的 `html::page::image_base`、`html::pages::image_of`，测试里的 URL；`catmail-html` 的
  `serve_images` 文档。
- `shell/app.rs`、`system/update/windows.rs` 的注释；`gui.md`、`background.md`、ROADMAP。
- 验证：macOS 上 fmt、clippy、全部测试、cargo deny。Windows、Linux 靠 CI。⚠️ 还没在真机上看过：Windows 正文的
  图片（内嵌、远程、换邮件），Windows、Linux 上的注销（写信窗口先存、关不了时拒绝注销）。
