## ADDED Requirements
### Requirement: 模糊搜索保留文件排名
文件列表 SHALL 在模糊相关度排序下优先展示完整同名文件，忽略大小写。
#### Scenario: 重复目录
- **WHEN** 搜索结果按顺序来自 A、B、A、A，且属于同一操作区域
- **THEN** 树形列表 SHALL 显示 A、B、A 三段，各段独立折叠和选择，清空搜索恢复普通树
#### Scenario: 跨状态匹配
- **WHEN** 已修改文件仅部分匹配而未修改文件完全匹配
- **THEN** 未修改文件 SHALL 在相关度排序下排在前面
