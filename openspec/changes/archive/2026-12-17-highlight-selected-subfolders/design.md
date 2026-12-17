## Context

选区已记录目录和文件路径。

## Goals / Non-Goals

让高亮与操作一致，保留筛选、分组和按文件计数的规则。

## Decisions

按同组祖先和已选路径判断子目录，沿用主题选中色。

## Risks / Trade-offs

按路径段匹配，排除相似前缀和已移出选区的子树。
