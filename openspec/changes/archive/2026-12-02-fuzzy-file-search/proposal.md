## Why

用户只记得文件名或目录名中的几个字母时，连续文本搜索需要反复补全关键词。模糊搜索让用户直接输入缩写，在现有文件窗格中找到路径并查看差异。

## What Changes

- 增加可切换的模糊搜索，保留普通和正则模式。
- 默认分组中按匹配分数排列，显式排序继续使用用户选择的字段。

## Capabilities

### Modified Capabilities

- git-operations 增加路径模糊匹配。

## Impact

文件窗格、搜索设置与 Rust 匹配库。
