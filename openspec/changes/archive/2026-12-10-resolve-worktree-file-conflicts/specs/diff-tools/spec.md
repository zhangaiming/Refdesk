## ADDED Requirements

### Requirement: Luban 工作簿三方合并
Refdesk SHALL 对支持的 Luban OOXML 工作表导出带类型的语义文本，按表、记录和字段计算三方修改，忽略纯格式变化。

#### Scenario: 编辑和保存
- **WHEN** 用户选择或编辑冲突值并选择 ours 或 theirs 的格式
- **THEN** Refdesk SHALL 将合并内容写入所选格式的工作簿，按内容更新行和数据范围，保留 Git 未合并索引以供用户暂存。

#### Scenario: 无法安全保存
- **WHEN** 工作簿结构无法安全改写，或索引阶段或工作树文件在编辑期间发生变化
- **THEN** Refdesk SHALL 报告原因并保留工作树与索引。
