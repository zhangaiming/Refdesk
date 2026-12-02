## Why

工作树搜索会遍历所有已忽略文件，在大型仓库中也会搜索缓存和构建产物。用户希望默认沿用 Git 的忽略规则，同时为少量需要检索的文件或目录保留入口。

## What Changes

添加搜索开关和按仓库保存的例外路径。

## Capabilities

### Modified Capabilities

- desktop-workbench

## Impact

文件面板、会话设置和 Git 文件目录查询。
