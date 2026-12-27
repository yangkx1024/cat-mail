# 附件快速预览、全部保存与拖出

- 日期：2026-12-22
- 类型：功能

## 背景

附件点击原先只弹保存对话框；需要快速预览、一次保存全部附件，并能把附件拖到 Finder 或其他应用。

## 决策

- 点击附件条打开系统预览：macOS 用 `qlmanage -p`，其他平台用系统默认应用打开；附件条右侧另有保存按钮，保留原来的单个保存功能。
- 附件多于一个时增加“Save all”按钮，选择目标文件夹后逐个下载写入，并自动给重名文件加序号后缀。
- macOS 上通过 AppKit `beginDraggingSessionWithItems:event:source:` 启动原生文件拖动，把临时文件 URL 作为文件拖出；按下附件后开始准备临时文件，移动超过阈值时触发；其他平台保留点击预览/保存（nsh 暂不提供跨窗口/系统拖出）。
- 附件下载和临时文件仍经引擎 `attachment_content` / `hand_off`，不改变读信安全规则。

## 方案

- `catmail-gui/src/mailbox/reader/mod.rs`：`preview_attachment`、`save_all_attachments`、`unique_path`、`AttachmentDrag` 状态与拖动触发；`reader/view.rs` 附件条改为预览区域加保存按钮并显示 Save all。
- `catmail-gui/src/shell/appkit.rs` `/ `shell/mod.rs`：macOS 原生拖出实现和其他平台返回未启动的 `drag_file`。
- `catmail-gui/src/tests/features.rs` 覆盖附件条、预览区域和 Save all 按钮渲染；`reader/mod.rs` 单测覆盖扩展名推断与重名保存路径。

## 后续修正

- 预览只打开白名单类型（纯文本、PDF、常见位图）；其他类型，包括可执行文件和 SVG/HTML，点击后走显式保存对话框，不交给系统默认程序。
- 附件点击只准备一次临时文件：macOS 拖拽在指针越过阈值后才下载并写 `handoff/attachments/`，与预览共用已准备路径（用前检查文件仍在，过期清理后会重新准备）；非 macOS 不启动拖拽准备。拖拽状态机与 `unique_path` 移到 `catmail-frontend::mailbox::attachments`，手势按 generation 校验，释放后不会启动旧拖拽。
- macOS 启动原生拖拽前检查左键仍按下；`hand_off_as` 写的临时文件标为下载来源（macOS 隔离属性、Windows `Zone.Identifier`）。`qlmanage` 子进程在后台等待回收；保存按钮 tooltip 重新使用带文件名的 `reader.save_attachment_tooltip`，预览/保存错误信息补上名称和原因，Save all 从下载目录开始，去掉多余的附件数量说明，文档补充 `handoff/attachments/`。
- 测试覆盖拖拽状态机与文件名去重、预览点击只生成一份 handoff、Save all 写文件、危险类型走保存、`hand_off_as` 清理旧子目录。
