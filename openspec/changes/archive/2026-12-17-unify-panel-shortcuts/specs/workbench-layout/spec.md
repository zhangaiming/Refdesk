## ADDED Requirements

### Requirement: 面板快捷键
系统 SHALL 根据当前操作的面板解释通用快捷键。
#### Scenario: 在面板中操作
- **WHEN** 用户按 Ctrl+F 或 Ctrl+C
- **THEN** 支持该操作的活动面板查找或复制本面板内容，其他面板不响应。输入框保留文本编辑快捷键。
#### Scenario: 在代码视图中操作
- **WHEN** 用户在文本差异或追溯中查找、复制、全选、跳转或取消
- **THEN** 两个视图使用相同的快捷键，路径历史中的快捷键不触发背后的面板。

#### Scenario: 键盘切换面板
- **WHEN** 用户按 Ctrl+Shift+数字选择面板
- **THEN** 工作台显示并激活对应面板，后续操作针对该面板。

#### Scenario: 文件与变更导航
- **WHEN** 用户按 Ctrl+L、Ctrl+Shift+L 或 F6、Shift+F6
- **THEN** 文件视图按所选目标打开历史或追溯，差异视图按方向定位相邻变更。
