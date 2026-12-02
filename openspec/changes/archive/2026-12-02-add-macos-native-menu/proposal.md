## Why

macOS 的应用内顶栏占用工作区高度，布局、外观和 Diff 工具设置可从系统菜单栏访问。

## What Changes

- 移除 macOS 主窗口的应用内顶栏，保留系统标题栏和窗口控制。
- 在「显示」菜单提供布局和外观，在应用菜单提供 Diff 工具设置。
- 菜单随工作区状态更新。Windows 继续使用现有标题栏入口。

## Capabilities

### Modified Capabilities

- `desktop-workbench` 使用平台对应的工作台入口访问布局、外观和 Diff 工具设置。

## Impact

涉及主窗口、布局与主题命令、macOS AppKit 菜单依赖及使用说明。
