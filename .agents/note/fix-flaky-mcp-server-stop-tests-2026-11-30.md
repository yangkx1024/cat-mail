# 修复 MCP 服务器停止相关测试的偶发失败

- 日期：2026-11-30
- 类型：修复

## 背景

issue #428：`catmail-frontend` 的 `settings::mcp::tests::follows_the_settings` 在跑全套测试时偶发失败，断言的是服务器停掉后 `!reachable(addr)`。

用 16 个进程并行循环跑这个测试二进制 4 分钟复现：失败 192 次，其中 `shutting_down_stops_the_server` 161 次、`follows_the_settings` 9 次是"停掉后端口还能连上"；在连上之后发一个 HTTP 请求看是谁在答：143 次是 `FakeHttp`（更新源测试），39 次是别的 MCP 服务器，还有 TCP 自连接（源端口恰好等于目标端口）。另有约 20 次是"刚放掉的空端口在服务器去绑之前被别人绑走"（`follows_the_settings` 换端口那一步、`says_why_it_cant_listen` 放掉端口后重新打开那一步）。Linux 的 `bind(0)` 很容易把刚放掉的端口再分出去，同进程、别的进程都有。

`catmail-mcp` 的 `a_stopped_server_listens_no_more` 是同样的写法（停掉后断言连不上），4 个进程并行跑 2 分钟失败 3 次。

## 决策

- "连不上"不能说明"我们的服务器停了"。issue 里的想法是问一句看是不是 MCP 服务器，但复现里有 39 次连上的正是别的测试的 MCP 服务器，所以要认的是**这个测试自己的**服务器：fixture 建一个 token，用它发 `initialize`，只有 fixture 的服务器认这个 token、答出 `serverInfo`。别的监听、别的 MCP 服务器（401）、自连接、不 accept 的监听（超时）都算"不是"。断言之前先确认停之前它是 `true`，免得检查本身恒假。
- 只断言 `Off`、把"连不上"留给 `catmail-mcp` 的想法没采用：`catmail-mcp` 那边同样有并行的监听，问题一样。
- 换端口时被抢：重试换一个端口，避开问过的（同一个设置再问不会重试）和第一个服务器的（它停了就空出来了，`bind(0)` 很可能把它发回来）。第一版没避开这两种，压测里又出了 6 次。
- `says_why_it_cant_listen` 不再放掉端口再验证能打开，而是端口一直占着，关了再开时再次得到"被占用"：一样证明会重新尝试，没有竞争。

## 方案

- `crates/catmail-frontend/src/settings/mcp.rs`：`Fixture` 带一个 token；`reachable` 换成 `serves(addr, secret)`（`ureq`，不走代理）；`follows_the_settings` 换端口时重试；`says_why_it_cant_listen` 端口一直占着。
- `crates/catmail-mcp/src/tests/mod.rs`：`send_bytes` 拆出 `send_on`（在已连上的流上发），新增 `answers(addr, secret)`；`server.rs` 的 `a_stopped_server_listens_no_more` 用它。
- 验证：同样 16 路 × 4 分钟压前端测试，0 次失败（修之前 192 次）；`catmail-mcp` 的 `tests::server` 4 路 × 2 分钟，修之前 3 次失败，修之后 0 次。路数再多会把临时端口耗尽（TIME-WAIT），失败就全是 `bind` 的 `AddrInUse`，看不出别的。
