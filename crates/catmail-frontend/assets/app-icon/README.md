# 应用图标

暖白信封上盖一枚橘色猫脚印，信封略微倾斜，外层为圆角底板。三份 SVG 的画布均为
512 × 512，可无损缩放，无字体、脚本、外部资源或位图依赖。

- `catmail.svg`：默认亮色，通过 `prefers-color-scheme: dark` 自动切换暗色。
- `catmail-light.svg`：固定亮色，所有颜色直接写入 SVG 属性。
- `catmail-dark.svg`：固定暗色，所有颜色直接写入 SVG 属性。
- `catmail-menu-bar.svg`：托盘用的单色模板图，只有信封和猫爪、不倾斜，没有底板；只看 alpha，按面板的颜色着色。
  Linux、Windows 上有未读时在它右上角加挖空数字的角标（`tray::badged`）。

浏览器可使用自动版；桌面图标加载器通常不响应 CSS 媒体查询，应根据主题选择固定版本。
macOS 的 `.icns`、Windows 上窗口和通知用的 `.ico` 由 `catmail-light.svg` 生成（见
`docs/architecture/packaging.md`、`docs/architecture/background.md`）。
