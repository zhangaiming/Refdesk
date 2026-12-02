## Why

大型工作树搜索时，每次输入都会在绘制线程扫描和排序路径并构建列表，导致输入卡顿。未跟踪和未修改项也可能排在更需要处理的已跟踪变更之前。

## What Changes

后台构建文件目录索引和搜索列表，只接收当前范围的最新结果。默认搜索排序优先已跟踪变更。

## Capabilities

### Modified Capabilities

- git-operations

## Impact

文件浏览、后台读取调度和首项预览。
