# 修好 Windows 上的正文显示和"显示远程图片"的 panic

- 日期：2026-11-30
- 类型：修复

## 背景

第一次在真的 Windows（virt-manager/SPICE 虚拟机，WebView2）上用，读信区的正文出了几处问题：

- 正文一片空白，打开 DevTools 才画出来；日志里每封都是 `the page didn't say it painted; shown anyway`。
- 画出来以后只有一行高；点正文里的链接，远程网页直接在 web view 里打开。
- 每次开窗都有一条 `the message's page was left: showing it again`，页面多载一遍。
- 点"Show remote images"后引擎线程 panic：`web/mod.rs` 的 `local()` 不在窗口里（"a window's own state, read in
  the window"）。

在虚拟机的 DevTools 里逐个排查：`window.nsh`、`chrome.webview` 都在，bridge 的监听也挂上了；从 Console 直接
`postMessage("h:…")` 能把正文撑高，放进 `setTimeout` 里就不行；点链接没经过 bridge 的 `click`。环境变量
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--disable-features=CalculateNativeWinOcclusion` 让正文不开 DevTools 也能画出来。

## 决策

- **WebView2 关 JS 的语义和 WebKit 不同**：nsh 把 `java_script_enabled(false)` 映射成 `IsScriptEnabled=false`，注入的
  脚本只执行同步的一遍，挂上的回调（事件、定时器、`ResizeObserver`、`rAF`）都不调。Windows 上改为不关 JS：邮件的
  脚本照样跑不了（CSP `default-src 'none'`、清洗）。考虑过只在注入脚本里同步报一次高度，但链接拦截、横向滚动、
  `painted` 都靠回调，不可行。这是 Chromium 的原生行为，不是 nsh 的问题：Blink 关了脚本就不调主世界里的回调
  （`IsCallbackFunctionRunnable`、`ScheduledAction`），只有隔离世界例外，而 WebView2 没有让注入脚本跑在隔离世界
  的接口。所以只关页面自己的脚本只能靠 CSP，一直这样。
- **所有平台加 `allow_navigation([])`**：nsh 在三个平台上都在请求之前拒掉 http/https 顶层导航。Windows 开了 JS 以后
  这层更要紧：远程网页根本载不进来，它的 JS 也就没机会跑。`StaysOnPage` 留着兜别的 scheme（拖进来的 `file:`）。
- **遮挡判断由应用关掉**：WebView2 的 loader 从环境变量读附加参数，在 `main` 最前面（还没有别的线程）设。要不要
  遮挡判断是应用的取舍，不是 nsh 的问题。
  用户自己设了这个变量就不动：Chromium 的同名开关只认最后一个，加在后面会顶掉用户的 `--disable-features`。
  代价是窗口被挡住时页面照样画；不关的话，虚拟机和远程桌面里正文都是空白。
- **`StaysOnPage` 认 `data:`**：WebView2 的 `NavigateToString` 报的 URL 是装着页面的 `data:`，页面自己导航不到那里。
- **panic**：读信区的"Show remote images"在按钮的 press 里直接 `spawn`，任务归按钮所在的 `when` 分支。最后一批
  图片一到，按钮消失、分支被销毁，任务还在同一次 poll 里往下走，读窗口状态就找不到 context。迁到窗口自己的
  `local`（run_app）之前读的是 `global`，所以以前没出事。改成由 `web::show_remote_images` 自己在窗口下 spawn、
  交回任务：按钮会随最后一张图消失，这条规矩放在按钮旁边，读信区和写信窗口不必各自记着。和平台无关，
  所有远程图片一批到齐时都会触发；结果是最后一批图片不显示。
- 图片（`catmail-image:`）在 Windows 上仍不显示：nsh 的 Windows 后端没有 `url_scheme`，等上游。

## 方案

- `crates/catmail-gui/src/web/mod.rs`：`SCRIPTS`（`cfg!(windows)`）、`allow_navigation([])`、`set_up_webview2`（`main.rs`
  最先调用它）；`show_remote_images` 在窗口下 spawn 并交回任务，读信区（`mailbox/reader`）和写信窗口的引文
  （`windows/composer/quote.rs`）不再自己 spawn。
- `crates/catmail-frontend/src/html/mod.rs`：`StaysOnPage::navigated` 不把 `data:` 当离开，测试补上 WebView2 的 URL。
- `crates/catmail-gui/src/shell/headless.rs`：`Desktop` 记下测试期间 `nsh-engine` 线程的 panic，结束时有就失败
  （nsh 接住任务里的 panic，以前测试看不出来）。`tests/reading.rs` 新增 `shows_the_remote_images_asked_for`
  （testkit 的 `FakeHttp`），修复前因引擎 panic 失败。
- 文档：`docs/architecture/gui.md`（脚本、不离开页面、Windows 的遮挡判断、图片）、`testing.md`、ROADMAP。
- 验证：Linux 上全套检查；Windows 交叉 clippy，wine 里跑 `catmail-gui` 的测试。WebView2 的行为（开 JS、遮挡
  参数）只能在虚拟机里装上新包看。
