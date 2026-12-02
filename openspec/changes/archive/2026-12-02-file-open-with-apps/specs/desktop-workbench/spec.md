## ADDED Requirements

### Requirement: 使用指定应用打开工作树文件

文件菜单 SHALL 依据本地文件类型与本机应用提供快捷入口。

#### Scenario: 源码与表格快捷入口

- **WHEN** 用户右键本地源码，或扩展名为 CSV、XLSX 的文件
- **THEN** 文件菜单 SHALL 在相应工具可用时显示 VS Code 或 Excel 快捷入口，扩展名匹配忽略大小写

#### Scenario: 选择打开方式

- **WHEN** 用户展开「打开方式」
- **THEN** 菜单 SHALL 提供可用的编辑器、默认应用、文件管理器及可用的终端，作用于被点击的本地文件或其所在目录
