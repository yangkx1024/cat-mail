# OAuth 登录的协议层与两家的 client id

- 日期：2026-12-01
- 类型：功能（OAuth 登录的第 1 步后半，#433）

## 背景

XOAUTH2 和 `accounts.auth` 已经做完（#435），还缺向服务商拿 token 的那一半：拼授权 URL、等浏览器回来、
换 token、刷新。两家的客户端也注册好了，并用独立脚本在真实账户上走通了整套流程（结果在 `oauth.md`）。

## 决策

- **手写，不用 `oauth2` crate**：它钉着 reqwest 0.12、base64 0.22、rand 0.8、thiserror 1，要再写一层适配
  我们的 reqwest 0.13。我们要的只是授权码 + PKCE、两种 grant 的 POST 和读 JSON，手写更小，也好按两家的实测
  调整（Microsoft 要在换 token 时再说一次 scope、Google 要带 secret）。
- **协议层不认服务商**：端点、client、额外参数都由调用方传（`Registration`、`Authorization::new` 的
  `params`），服务商的常量表留到 core（第 2 步）。
- **`state` 先于一切**：`code_from` 只认带本次 `state` 的地址，带 `error` 也一样，否则谁都能把浏览器引到
  回调地址上让登录失败。
- **回调监听同时读多个连接**：浏览器会预先开连接却不发请求，逐个读会卡住真正的那个；每个连接最多等 10 秒。
  不设总时限，交给调用方。
- **Google 的 client secret 不进仓库**：只从构建环境来，没有它就不提供 Google，免得公开仓库里出现可能被
  扫描器标出的 secret。发布的包由 release workflow 从仓库的 Actions secret 带上它；审核通过前，测试用户
  以外的人点 Google 登录会被 Google 拦下。两家的 client id 直接写进代码，可用环境变量换。
- **错误分类**：5xx 一律是 `Network`，body 里带了 OAuth 错误码（`server_error`，甚至 `invalid_grant`）也一样，
  所以 `Refused` 记着状态码：服务器出故障时说的话不能当成判决，不能因此让用户重新登录。
  `needs_sign_in()` 认 `invalid_grant` 等四种，`kind()` 先归到 `Auth`；第 2 步的
  `Reauthorize` 由 core 从 `needs_sign_in()` 转出来。

## 方案

- `catmail-proto/src/oauth/`：`mod.rs`（`Registration`、`Authorization`、PKCE、`Error`）、`loopback.rs`
  （`Loopback`）、`token.rs`（`TokenClient`、`Tokens`、`IdToken`）。新依赖 futures-util、getrandom、serde、
  serde_json、sha2、url，都已在工作区里。
- `catmail-testkit/src/oauth.rs`：`FakeTokenEndpoint`，`approve` / `decline` 代替授权页把浏览器送回，换
  token 时核对 client id / secret、redirect、S256；可设轮换 refresh token、固定的失败答复，记下每个请求的
  表单。它架在 `FakeHttp` 上：`FakeHttp::serve` 把整个请求（头和按 Content-Length 读的 body）交给闭包，
  原来的 `start` 按路径答复的用法不变。
- `catmail-proto/src/http.rs`：远程图片和 token 端点共用 `client_builder`（TLS、user agent、超时）和
  `web_url`（只认 http / https），各自加重定向策略。
- `catmail-core/src/oauth.rs`：两家的 client id 和环境变量覆盖；`MailClient::oauth_providers`。
- `release.yml`：四个构建步骤带上 Actions secret `CATMAIL_GOOGLE_CLIENT_SECRET`（已在仓库设好）；
  `build-flatpak.sh` 把设了的 `CATMAIL_*_CLIENT_*` 写进 cargo 配置的 `[env]`，flatpak-builder 的沙盒才读得到。
  本地验证过 `[env]` 能被 `option_env!` 读到、脚本对不合规的值报错。
- 测试：RFC 7636 的 S256 例子；授权 URL 的参数；`code_from` 的各种非答复与浏览器里的拒绝；id token；
  经本机回调的完整登录（含一个不发请求的预连接、favicon、伪造的 `state`）；粘回地址 + secret + 不轮换的刷新；
  轮换后旧 refresh token 要重新登录；code 只对它那次登录有效且只能用一次；token 端点的各种失败的分类。
- 文档：`oauth.md`（状态、应用注册、协议层的接口）、`packaging.md` 的发布、`protocol.md`、`architecture.md`、
  `AGENTS.md` 的 crate 表。
