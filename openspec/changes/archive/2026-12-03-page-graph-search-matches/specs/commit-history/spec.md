## ADDED Requirements

### Requirement: 按匹配提交数展示搜索结果
搜索 SHALL 在当前图范围内按原顺序显示首批最多 100 个匹配提交。

#### Scenario: 继续浏览匹配提交
- **WHEN** 用户滚动到结果末尾或点击下一页
- **THEN** 提交图 SHALL 追加最多 100 个匹配项，保留已有结果，末页显示实际剩余数量

#### Scenario: 全部结果已显示
- **WHEN** 当前范围内已经没有更多匹配项
- **THEN** 客户端 SHALL 停止分页并保留已显示的结果
