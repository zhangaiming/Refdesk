## Context

文件窗格已支持同组多选。提交图的丢弃命令从索引恢复工作树，成功后通过定向状态读回和后台全量状态校准更新界面。

## Decisions

- 右键已选的合格文件时使用当前筛选结果中的合格选择，右键未选文件时只使用该行。菜单和确认框显示实际的目标数量，单文件确认显示路径。
- 使用共享危险操作确认框，默认聚焦取消。确认内容列出恢复到暂存区和移到回收站的数量。后台从 Git 状态重新确认目标的类别，检查路径占用、目录和符号链接父路径。
- 已跟踪文件使用一次 `git restore --worktree`，通过以 NUL 分隔的路径列表保留字面和长路径。未跟踪文件使用系统回收站 API。混选时先恢复已跟踪文件，再次确认未跟踪路径状态后移入回收站。操作结束后以 Git 状态校准界面，系统回收失败时报告错误。
- macOS 使用 `NSFileManager` 移动到废纸篓。Windows 通过 `IFileOperation` 设置 `FOFX_RECYCLEONDELETE`。 [Apple FileManager](https://developer.apple.com/documentation/foundation/filemanager/trashitem%28at%3Aresultingitemurl%3A%29?changes=_1) · [Microsoft IFileOperation](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags)
