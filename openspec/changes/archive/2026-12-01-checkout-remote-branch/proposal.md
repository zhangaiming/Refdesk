## Why

远程分支右键菜单缺少检出入口，用户需要在终端建立本地跟踪分支。

## What Changes

允许用户从没有本地跟踪分支的远程分支创建并切换本地分支，确认时可编辑本地名称。

## Capabilities

### Modified Capabilities

- `git-operations` 增加从分支树检出远程分支的操作。

## Impact

涉及分支树、创建分支弹窗和 Git 写操作。
