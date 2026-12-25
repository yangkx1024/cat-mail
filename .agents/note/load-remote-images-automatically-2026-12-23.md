# 设置开关：打开邮件时自动加载远程图片

- 日期：2026-12-23
- 类型：功能

## 背景

远程图片默认一律拦截，只能逐封点“Show remote images”。布局全靠图片的营销邮件每封都要点一次，设置里没有全局开关，也没有“总是显示此发件人的图片”。issue #537 提出希望能自动加载。

## 决策

- 只做一个全局开关（`Settings::load_remote_images`），不做按发件人记忆：粒度更粗，但实现和心智都简单，与现有的“授权不记住发件人”设计冲突最小；按发件人方案留给作者取舍。
- 默认关：下载会向发件人暴露“邮件已被打开”，隐私默认不能因为加了开关而改变。
- 自动加载复用按钮的同一条路径（读信区 `show_remote_images` → `web::show_remote_images`），不另写下载逻辑；缓存命中的仍先应答，只下载缺的。
- 写信窗口里引用原文的远程图片仍逐次确认，不受此开关影响：那是另一处授权面。
- 设置页“Remote images”的缓存说明文案仍写“你选择显示的”，开开关也算一种选择，未改文案。

## 方案

- `catmail-frontend` 的 `Settings` 加 `load_remote_images`（serde 缺省 false，旧设置文件读出为关）；单元测试覆盖默认关、旧文件关、文件中为 true 时读回 true。
- 设置界面 Reading 页在“Mark messages as read when opened”下加同名开关；四个语言目录加 `settings.reading.load_remote_images`。
- 读信区 `open_message` 在登记缓存命中之后，若开关开着就调用与按钮相同的 `show_remote_images`。
- `docs/architecture/gui.md` 远程图片一条补记常开授权。
- 验证：frontend 单元测试；GUI 无头测试新增三条——默认打开不发请求且按钮仍在、开着开关打开即下载且按钮自行消失、设置页开关能翻转该标志。原有 `shows_the_remote_images_asked_for` 与新测试共用同一份准备代码。
