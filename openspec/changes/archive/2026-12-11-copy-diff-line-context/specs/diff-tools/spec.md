## MODIFIED Requirements

### Requirement: 在文本差异中选择和使用内容

文本差异两栏 SHALL 支持选择部分文本、跨行拖选及右键菜单。

#### Scenario: 复制和查找

- **WHEN** 用户右键单侧文本
- **THEN** 有选区时 SHALL 可复制所选内容；复制全部 SHALL 获取该侧完整文本，搜索 SHALL 可定位该栏显示文本中的匹配位置

#### Scenario: 复制带行号的摘录

- **WHEN** 用户在文本差异任一栏选择「复制行号和内容」
- **THEN** 客户端 SHALL 将仓库相对路径、源行号或行范围以及 Markdown 代码块复制到剪贴板。该栏有选区时使用所选文本，否则使用右键所在行。
- **AND** 普通和冲突工作树 SHALL 省略版本行，其余来源 SHALL 另起一行标明 Git 版本。
- **AND** 操作 SHALL 无需 ChatGPT 窗口，且不会切换应用或自动粘贴。

#### Scenario: 当前对话草稿

- **WHEN** 用户复制差异摘录时 ChatGPT 已打开
- **THEN** 客户端 SHALL 保持当前草稿内容不变。

#### Scenario: Windows 对话记录持有焦点

- **WHEN** ChatGPT 上次聚焦在对话记录区，用户在 Refdesk 复制摘录
- **THEN** 客户端 SHALL 将摘录写入剪贴板并保持 Refdesk 焦点。
