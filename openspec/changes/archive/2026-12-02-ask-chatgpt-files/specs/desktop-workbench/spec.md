## ADDED Requirements

### Requirement: 将选中文件路径交给 ChatGPT

文件面板 SHALL 在 ChatGPT 桌面窗口可用时提供「询问ChatGPT」。

#### Scenario: 右键选区内外的文件

- **WHEN** 用户通过文件右键菜单选择「询问ChatGPT」
- **THEN** 客户端 SHALL 将所点行所属选区的仓库相对路径追加到当前草稿；所点行在选区外时仅使用该行。工作树路径省略版本，其他来源附带 Git 版本，删除文件取删除前的版本。
