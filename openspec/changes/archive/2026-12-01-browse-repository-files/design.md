## Context

SmartGit 的文件视图支持名称与状态筛选，目录视图可限定文件列表范围，Log 可针对选中的文件或目录。参见 [文件视图](https://docs.syntevo.com/SmartGit/Latest/Manual/GUI/Repository/Repositories-Directories-and-Files) 和 [Log](https://docs.syntevo.com/SmartGit/Latest/Manual/GUI/Log)。

## Decisions

沿用暂存、未暂存和冲突分组。工作树的已跟踪与忽略路径按需在后台读取，与已有变更按路径去重。查询覆盖隐藏的状态，清空后恢复勾选项。目录选择限定到子树；历史提交使用所选版本。路径日志从对应版本读取，文件跟随重命名。

## Risks / Trade-offs

大型仓库可能有大量忽略文件。普通变更列表沿用现有状态读取，扩展目录清单按仓库和版本缓存；后台结果需匹配当前请求。
