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
- changelog 是唯一的来源：AppStream 元数据只提交一个空的 `<releases/>`，构建 Flatpak 时从 changelog 生成
  每个版本的 `<release>`。起初是发布时把这一条插进元数据提交，但那样说明存了两份、没有东西保证一致，改旧说明
  要改两处。发布也不再改元数据，元数据里"最新版本是这次"的检查换成 changelog 的。
- 解析、检查、改标题、生成 AppStream 都在一个脚本 `packaging/release-notes.py` 里，workflow 只调用它：本地能跑，
  不用把 workflow 的步骤抄出来测。用 Python：要把 Markdown 转成 AppStream 的标记，bash/awk 写不清楚；GNOME
  SDK 和 GitHub 的 runner 都有 python3，dev shell 也加上了。
- AppStream 只认段落、列表和 `<em>`/`<code>`，所以只支持段落、一层 `- ` 列表和几种行内写法，别的写法报错，
  不写完整的 Markdown 转换。`appstreamcli news-to-metainfo` 不合用：它要 NEWS 的格式，还会重写整个元数据文件。
- 格式在写它的 PR 里检查：改 `CHANGELOG.md` 的 PR 会跑 release workflow，`version` job 每次先 `check`，只改
  changelog 时不构建任何平台。`ci.yml` 忽略 `*.md`，放那里查不到。
- 说明仍经 `version` job 的输出传给 `macos`、`windows-feed`、`publish`，没改成各 job 从签出的 changelog 取：
  `publish` 没有签出代码，Windows runner 上 `python3` 不一定叫这个名字。

## 方案

- `packaging/release-notes.py`：`check <版本>`（每节都能转换，最新的发布是这个版本）、`release <版本> <日期>`
  （改 changelog 并打印说明）、`latest`、`metainfo <文件>`（填好 `<releases/>` 后打印）。
- `.github/workflows/release.yml`：`version` 步骤先 `check` 当前版本，发布时 `release` 取说明作为 `notes` 输出；
  删掉 generate-notes 步骤和改元数据的那段；PR 的触发路径加上 `CHANGELOG.md`，`release-notes.py` 算 Linux 的打包。
  版本必须比当前新（原来"填当前版本直接发布"只用于第一次发布，现在那一节已经在 changelog 里了）。
- `packaging/linux/net.yangkx.catmail.yml`：构建时用脚本生成 metainfo；`update-flatpak-repo.sh` 的版本检查改读
  `release-notes.py latest`。
- `CHANGELOG.md` 补上 0.1.0 和 0.1.1；`flake.nix` 的 dev shell 加 `python3`；`docs/architecture/packaging.md` 更新。
- 验证：actionlint 通过；在副本上跑了脚本的每个命令，`release` 改出的 changelog 和 `metainfo` 生成的元数据
  （带行内代码、`&`、`<`、强调、链接）`appstreamcli validate` 通过；嵌套列表、标题、`*`/数字列表、引用、
  代码块、列表项后空行再缩进、版本顺序错、标题格式错、空的版本节都报错。Flatpak 构建里的 python3 由这个 PR 的
  release workflow 实际构建验证。
