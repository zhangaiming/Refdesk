## RENAMED Requirements

- FROM: `### Requirement: 将选中文件路径交给 ChatGPT`
- TO: `### Requirement: 复制选中文件的路径和版本`

## MODIFIED Requirements

### Requirement: 复制选中文件的路径和版本

文件面板 SHALL 提供「复制行号和内容」。

#### Scenario: 右键选区内外的文件

- **WHEN** 用户通过文件右键菜单选择「复制行号和内容」
- **THEN** 客户端 SHALL 将所点行所属选区的仓库相对路径逐行复制到剪贴板；所点行在选区外时仅使用该行。工作树路径省略版本，其他来源附带 Git 版本，删除文件取删除前的版本。
