## Why

Refdesk 的外观需要手动切换。Windows 和 macOS 改变应用外观时，用户可以让工作台跟随系统，并为亮色和暗色分别选择配色。

## What Changes

- 在两端的「外观」菜单加入「跟随系统」与「跟随系统配色」。
- 分别保存亮色、暗色和手动主题的稳定 ID。
- 新数据目录默认跟随系统，已有配置继续恢复原先的主题。

## Capabilities

### New Capabilities

### Modified Capabilities

- `desktop-workbench` 增加系统外观跟随、亮暗配色选择与配置兼容。

## Impact

涉及会话配置、主题解析、工作台重绘、Windows 窗框和 macOS 原生菜单。两端沿用现有 eframe 的系统外观输入。
