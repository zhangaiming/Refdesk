## Why

用户配置了分叉后的合并或变基策略，工具栏拉取仍会因强制仅快进而失败。

## What Changes

- 「拉取」启用自动暂存，「原始获取」执行普通拉取，「获取」继续只更新远端引用。
- 更新确认文案和使用说明，并验证本地改动的处理。

## Capabilities

### Modified Capabilities

- `desktop-workbench` 新增「原始获取」按钮。
- `git-operations` 的拉取策略由当前仓库的 Git 配置决定。

## Impact

涉及 Git 操作、工具栏确认文案及临时仓库测试。
