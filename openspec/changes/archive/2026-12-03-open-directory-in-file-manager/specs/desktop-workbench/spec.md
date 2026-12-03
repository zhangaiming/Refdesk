## ADDED Requirements

### Requirement: 从目录菜单打开文件管理器

目录右键菜单 SHALL 提供「文件管理器」。

#### Scenario: 打开本地目录

- **WHEN** 用户在仓库根、树节点、目录搜索结果或文件窗格目录菜单选择「文件管理器」
- **THEN** 客户端 SHALL 打开当前工作树中所点目录的内容。该目录在本地不存在时禁用此项。
