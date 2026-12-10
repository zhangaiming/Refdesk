## Why

工作树需要可验证的删除结果和明确的删除模式。Git 将 XLSX 记录为二进制冲突，配置表需要按实际字段内容解决。

## What Changes

- 分别提供移到系统回收站和永久删除。
- 在冲突文件菜单中提供取整侧、重建冲突和暂存结果等操作。
- 提供 Luban 工作簿的语义文本三方合并和格式来源选择。

## Capabilities

### Modified Capabilities

- `desktop-workbench`：文件删除和冲突菜单。
- `diff-tools`：Luban 工作簿冲突编辑和保存。

## Impact

涉及工作树文件菜单、Git 索引写入、系统回收站以及 XLSX 读取和保存。
