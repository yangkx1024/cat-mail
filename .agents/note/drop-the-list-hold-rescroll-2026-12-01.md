# 去掉右栏开关后 `list::hold` 的再滚

- 日期：2026-12-01
- 类型：重构

## 背景

右栏打开、关上时，`list::follow_selection` 在同一次提交里用一个不带动画的 `scroll_to_index` 把选中的那封放回原处。
macOS 上这次滚动落地后那封还会再偏：先往上滚几行，再打开视口底部那封，下一帧它往上跳 124 到 180 点，列表报的
滚动位置却没变。原因没查实，所以 `list::hold` 在变完之后的两帧里每帧按同样的目标再滚一次。longbridge/nsh#3361
修了 #3235（核心记录 `ScrollBy` 和 `ScrollTo` 的顺序、macOS 静止时越界的偏移），#3235 那段纯偏移已在
`pin-nsh-to-main` 时删掉；剩下的再滚可能也已不需要（#420）。

## 决策

- 在 nsh `c1df2c52`（#431）上去掉再滚，只留 `follow_selection` 的那一次，在 Mac 上手动试：都不跳，于是删掉。
  跳动的原因仍没单独查实，按现象看是同一个 nsh 问题，随 #3361 一起修了。
- `Place` 只为了让 `hold` 能再发一次同样的参数，一起去掉，直接调 `scroll_to_index`。

## 方案

- `crates/catmail-gui/src/mailbox/list/mod.rs`：删 `hold` 和 `Place`。
- `docs/architecture/gui.md`：删「右栏打开、关上」里的 ⚠️、「已知问题与上游」和「升级 nsh 时核对」各一条。
- 验证：Mac 上手动试了三种情况，都不跳：先往上滚几行再打开视口底部那封；关上右栏，那封留在原处；打开靠近列表
  顶上的那封，顶上没有空一块。`cargo fmt`、`clippy -D warnings`、`cargo test --workspace`。
