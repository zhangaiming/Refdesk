## ADDED Requirements

### Requirement: 在提交图中选择连续范围

Refdesk SHALL 支持按当前提交图显示顺序用 Shift 和两次点击选择连续的提交行。

#### Scenario: 选择和调整提交范围

- **WHEN** 用户选中一条提交并用 Shift 点击另一条
- **THEN** 提交图 SHALL 高亮两端及之间的提交行，包括滚动后进入视口的已选行
- **AND** 再次使用 Shift 点击时 SHALL 保留起点并调整范围

#### Scenario: 开始新的提交选择

- **WHEN** 用户普通点击提交、切换到工作树或切换仓库，或提交图重建了行顺序
- **THEN** Refdesk SHALL 清除原范围，高亮由当前选择决定

## MODIFIED Requirements

### Requirement: 提交行悬停时显示比较操作提示

提交行悬停提示 SHALL 在右下角以小于正文的字号和对比度较低的主题文字色显示提交比较的快捷操作。

#### Scenario: 悬停在提交行上

- **WHEN** 用户将光标停在提交行上
- **THEN** 悬停提示 SHALL 在提交信息下方靠右显示当前平台的提交比较按键及 Shift 范围比较提示
