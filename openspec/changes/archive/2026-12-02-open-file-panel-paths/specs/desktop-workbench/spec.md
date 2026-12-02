## ADDED Requirements

### Requirement: 从文件窗格打开本地文件

文件行右键菜单 SHALL 提供「打开」和「打开文件管理器」，使用当前工作树中被点击的路径。

#### Scenario: 打开或定位现存文件

- **WHEN** 用户右键文件并选择「打开」或「打开文件管理器」
- **THEN** 系统 SHALL 使用默认关联应用打开本地文件，或在 Windows 文件资源管理器及 macOS Finder 中选中该条目

#### Scenario: 本地文件缺失

- **WHEN** 本地工作树缺少文件
- **THEN** 「打开」SHALL 禁用；父目录仍存在时可打开该目录，父目录缺失时文件管理器入口 SHALL 禁用
