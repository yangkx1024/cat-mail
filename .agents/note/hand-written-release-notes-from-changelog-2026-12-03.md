# 发布说明改为手写的 CHANGELOG.md

- 日期：2026-12-03
- 类型：功能

## 背景

release notes 原来由 `version` job 调 GitHub 的 generate-notes 生成，列的是上个版本以来所有 PR 的标题。
其中大半是 CI、文档、网站、重构这些和用户无关的，而这同一份说明还会显示在 macOS 和 Windows 的更新窗口里。
Flatpak 的 AppStream `<release>` 只有版本和日期，GNOME Software 里看不到说明。

## 决策

- 说明写在仓库根目录的 `CHANGELOG.md` 里，发布前写在 `## Unreleased` 下；发布时移到 `## <版本> - <日期>` 下，
  和版本号一起进 "Release v<版本>" 提交。历史留在仓库里，以后网站要展示也有现成的来源。
- 没用 `workflow_dispatch` 的输入框：只能填一行，写不了列表。也没用先建 draft release 再由 workflow 取说明的
  办法：要提前知道版本号，说明也不进仓库。
- `Unreleased` 下为空就在推送之前失败，不回退到 generate-notes：发布总要有人写的说明。
- 用英文写，和 README 一样；更新窗口不按应用语言换。
- Flatpak 的说明也从同一段来：AppStream 只认段落、列表和 `<em>`/`<code>`，用一个 Python 小脚本把受限的
  Markdown 转过去，遇到标题、引用、代码块、嵌套列表就报错（在推送前），不去写完整的 Markdown 转换。
  没改用 `<releases type="external">` 单独的文件：版本号本来就写在元数据里，放在一起少一个文件。

## 方案

- `.github/workflows/release.yml`：`version` 步骤在提交前用 awk 取出 `Unreleased` 段（去掉开头的空行），
  为空则失败，再用 sed 在它下面插入新版本的标题，作为 `notes` 输出；删掉原来的 generate-notes 步骤。
  下游（macOS appcast、Windows 更新源、GitHub release）照旧读 `needs.version.outputs.notes`。
  AppStream 那条改由 `packaging/linux/appstream-release.py` 从这段生成，插在 `<releases>` 最前面。
- `CHANGELOG.md`：补上 0.1.0 和 0.1.1 两节；元数据里这两个版本也补上同样的说明。
- `docs/architecture/packaging.md`：发布一节改成手写说明。
- 验证：actionlint 通过；把 `version` 步骤里这段抽出来在副本上跑（样例说明带行内代码、`&`、`<`、强调），
  生成的元数据 `appstreamcli validate` 通过；空段、嵌套列表、标题都报错。
