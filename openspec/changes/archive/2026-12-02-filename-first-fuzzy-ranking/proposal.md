## Why

浏览时保存的路径排序会覆盖模糊搜索的相关度。即便启用相关度，完整路径也可能借用目录中的字符，使文件名本身更符合查询的条目排在后面。

## What Changes

模糊查询独立记住排序，默认按相关度优先匹配文件名。

## Capabilities

### Modified Capabilities

- git-operations

## Impact

文件列表排序和会话设置。
