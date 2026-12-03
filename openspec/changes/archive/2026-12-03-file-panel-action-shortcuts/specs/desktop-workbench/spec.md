## ADDED Requirements

### Requirement: 文件列表键盘操作与删除
工作树文件列表 SHALL 提供删除菜单，并用 Ctrl+D 删除、Ctrl+Z 丢弃、Ctrl+T 暂存或取消暂存所选文件。在 macOS 使用 Command。

#### Scenario: 删除所选文件
- **WHEN** 用户确认删除
- **THEN** 工作树中的所选文件 SHALL 移至系统回收站，保留暂存区并刷新文件状态。

#### Scenario: 文件行焦点
- **WHEN** 文件行有焦点
- **THEN** Ctrl+F SHALL 聚焦本面板的筛选框，Ctrl+A 全选当前范围。输入框内的按键保留编辑语义。历史文件列表仅接受只读操作。
