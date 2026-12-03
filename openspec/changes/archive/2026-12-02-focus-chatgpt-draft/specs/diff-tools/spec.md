## MODIFIED Requirements

### Requirement: 在文本差异中选择和使用内容

文本差异两栏 SHALL 支持选择部分文本、跨行拖选及右键菜单。

#### Scenario: 复制和查找

- **WHEN** 用户右键单侧文本
- **THEN** 有选区时 SHALL 可复制所选内容；复制全部 SHALL 获取该侧完整文本，搜索 SHALL 可定位该栏显示文本中的匹配位置

#### Scenario: 当前对话草稿

- **WHEN** 用户选择「询问 ChatGPT」且已有 ChatGPT 窗口可用
- **THEN** 客户端 SHALL 在当前对话草稿末尾附上对应版本的文件路径、行号或行范围，以及选区或右键行的文本，发送由用户确认
- **AND** 路径 SHALL 相对于仓库根目录，摘录 SHALL 放在 Markdown 代码块内。普通和冲突工作树 SHALL 省略版本行，其余来源 SHALL 另起一行标明 Git 版本。

#### Scenario: Windows 对话记录持有焦点

- **WHEN** Windows 上当前 ChatGPT 对话的焦点位于记录区，用户选择「询问 ChatGPT」
- **THEN** 客户端 SHALL 聚焦该对话的输入框，确认焦点后追加到草稿。
