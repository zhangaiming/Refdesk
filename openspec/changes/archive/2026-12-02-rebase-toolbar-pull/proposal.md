## Why

用户希望在工具栏点击「拉取」时直接变基本地提交，即使仓库配置默认合并。需要根据仓库策略拉取时，仍可选择「原始获取」。

## What Changes

「拉取」明确传入 --rebase 并继续使用 --autostash。

## Capabilities

### Modified Capabilities

- git-operations

## Impact

Git 操作参数、确认提示和使用说明。
