# 修正 Linux 托盘读 portal 配色时的 GLib critical

- 日期：2026-11-29
- 类型：修复

## 背景

在 Linux 上从终端启动 `catmail-gui`，启动时会打出一条
`GLib-CRITICAL **: g_variant_get_variant: assertion 'g_variant_is_of_type (value, G_VARIANT_TYPE_VARIANT)' failed`，
桌面切换深浅色时也会再打一条。托盘图标照样跟着配色变，只是日志里多了这条 critical。设置 portal 的 `ReadOne`
回的是没有再包一层 `v` 的 `u`，而 glib-rs 的 `Variant::as_variant` 不先检查类型，直接调 `g_variant_get_variant`。

## 决策

按 nsh 自己跟随 portal 配色的写法来：先看值是不是 `v`，是才拆开。

## 方案

`system/tray/linux.rs`：把读配色的部分拆成纯函数 `scheme`，加了测试：裸的值、包了一层的值、类型不对的值都要
读对，而且不能打出 GLib critical（测试里装一个只记本线程 critical 的 log handler）。换回旧写法时这个测试会失败。
