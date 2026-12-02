## Why

文件窗格目前只能按连续文字搜索。用户想用一个表达式找到散布在不同目录下、文件名符合相同规则的文件，并在现有界面查看结果和差异。

## What Changes

文件窗格增加可选的正则搜索模式，匹配文件名及仓库相对路径，并显示语法错误。

## Capabilities

### Modified Capabilities

- git-operations 增加文件搜索模式。

## Impact

涉及 Rust 依赖声明、筛选逻辑、文件窗格和搜索设置。
