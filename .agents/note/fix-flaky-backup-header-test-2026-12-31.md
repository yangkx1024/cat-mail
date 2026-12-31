# Fix the flaky backup header test

- Date: 2026-12-31
- Type: fix

## Background

#601。`catmail-core` 的 `a_header_that_isnt_ours_is_refused` 偶尔失败，单独跑 800 次大约失败 1 次。

测试里有一种坏文件头是 `age-encryption.org/v1`，后面没有换行。测试把它直接接在文件的随机部分（nonce 和密文）前面。读第一行时会一直读到第一个换行符，所以结果取决于这次的随机字节：

- 随机字节里有换行符，前面又恰好是合法的 UTF-8：第一行成了 `age-encryption.org/v1` 加几个乱字符，报的是“请更新 catmail”；
- 第一个随机字节就是换行符：接着把随机字节当第二行读，报的是“为密钥加密的文件”；
- 其余情况报“encryption header”，测试要的是这一句。

三种情况下文件都被拒绝了，问题只在测试。

## Decisions

- **这种情况后面不再接随机字节。** 它要测的是“文件在第一行中间就结束了”，所以文件就到 `age-encryption.org/v1` 为止，结果是确定的。放弃的方案：断言只要求“被拒绝”，不看是哪一句话。那样这一项就看不出读文件头的代码走的是哪条路。
- **产品代码不动。** 第一行损坏的备份可能提示“请更新 catmail”而不是“文件已损坏”，#601 里顺带提到了。这是另一个问题，这次没有改。

## Implementation

- `crates/catmail-core/src/client/backup/age.rs`：测试里分出 `refused`（直接给整个文件），原来的 `with` 用它；没有换行的那一项从循环里拿出来，单独用 `refused` 断言。
- 验证：这个测试单独重复跑，不再失败。
