## Why

文件树中目录与文件逐级排列，用户希望在同一窗格内看到更多行。

## What Changes

文件视图按展示方式设置行高，树状模式使用 20 逻辑点，列表模式使用 25 逻辑点。

## Capabilities

### Modified Capabilities

- `workbench-layout`：分组、目录和文件行使用所在模式的行高。

## Impact

影响工作台和路径历史窗口共用的文件行绘制与滚动定位。
