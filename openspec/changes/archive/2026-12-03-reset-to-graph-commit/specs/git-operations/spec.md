## ADDED Requirements

### Requirement: 从提交图重置当前 HEAD
提交图 SHALL 提供「重置提交」操作，打开对话框选择 Soft、Mixed 或 Hard，默认 Mixed。

#### Scenario: 确认重置
- **WHEN** 用户确认模式
- **THEN** Git SHALL 将当前 HEAD 重置到被右键点击的提交，按所选模式处理暂存区与工作树并刷新历史与状态。

#### Scenario: 取消重置
- **WHEN** 用户取消对话框
- **THEN** 工作树、暂存区和分支 SHALL 保持原状。
