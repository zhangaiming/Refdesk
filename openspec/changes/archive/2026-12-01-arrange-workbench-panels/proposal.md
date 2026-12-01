## Why

查看提交历史和整理工作树时，常用的窗格和所需空间不同。固定布局也无法在操作结束后查看此前的 Git 输出。

## What Changes

支持移动窗格、调整分隔线、导入和导出本地布局。提供工作树和提交图预设，以及显示命令和执行结果的输出窗格。

## Capabilities

### New Capabilities

- `workbench-layout` 管理工作台布局和会话内命令输出。

### Modified Capabilities

- `desktop-workbench` 将固定窗格位置和高度改为由预设或自定义布局决定。

## Impact

涉及工作台绘制、会话设置和 Git 命令封装。
