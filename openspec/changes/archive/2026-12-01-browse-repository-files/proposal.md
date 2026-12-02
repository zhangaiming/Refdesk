## Why

文件窗格只能搜索 Git 变更。用户知道文件名时，还要离开 Refdesk 查找未修改或已忽略的文件，选择目录和查看路径历史也需要切换工具。

## What Changes

- 搜索覆盖工作树中的各类文件，空查询时可以按状态切换显示。
- 提供路径、文件名和状态排序，增加独立目录树及文件和目录的提交历史入口。

## Capabilities

### Modified Capabilities

- `git-operations` 更新工作树和提交的文件匹配范围。
- `desktop-workbench` 增加文件浏览、排序和路径历史。

## Impact

涉及只读 Git 查询、后台任务、文件窗格和布局。
