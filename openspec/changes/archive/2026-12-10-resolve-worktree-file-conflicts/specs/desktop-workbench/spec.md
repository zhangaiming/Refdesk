## MODIFIED Requirements

### Requirement: 文件列表键盘操作与删除
工作树文件列表 SHALL 分别提供「移到回收站」和「永久删除」，并用 Ctrl+D 打开移到回收站确认、Ctrl+Z 丢弃、Ctrl+T 暂存或取消暂存所选文件。在 macOS 使用 Command。

#### Scenario: 删除所选文件
- **WHEN** 用户确认移到回收站或永久删除
- **THEN** 工作树中的所选文件 SHALL 按确认的模式处理，保留暂存区并刷新文件状态。

#### Scenario: 浏览工作树文件状态
- **WHEN** 工作树文件列表显示已删除、未解决冲突或已暂存的条目
- **THEN** 已从工作树删除的条目 SHALL 显示删除状态，冲突文件名 SHALL 使用主题的删除前景色，已暂存文件名 SHALL 使用主题的新增前景色。

#### Scenario: 文件行焦点
- **WHEN** 文件行有焦点
- **THEN** Ctrl+F SHALL 聚焦本面板的筛选框，Ctrl+A 全选当前范围。输入框内的按键保留编辑语义。历史文件列表仅接受只读操作。

## ADDED Requirements

### Requirement: 选择冲突文件的解决方式
冲突文件菜单 SHALL 提供采用 Git 索引第 2 或第 3 阶段、采用可用的共同基础版本、重建可用的文本冲突和暂存手工结果的入口。

#### Scenario: 采用一方版本
- **WHEN** 用户确认采用 ours 或 theirs
- **THEN** Refdesk SHALL 将该版本应用到工作树并暂存；所选阶段缺失且另一侧存在时 SHALL 按删除处理。

#### Scenario: 重建文本冲突
- **WHEN** 用户确认重建一个具有双侧内容的文本冲突
- **THEN** Git SHALL 重建工作树的冲突标记并保留未合并索引。

#### Scenario: 工作树文件已移除但索引仍有冲突
- **WHEN** Git 报告文件仍有未合并索引阶段，且文件已不在工作树中
- **THEN** 文件列表 SHALL 同时显示未解决冲突和工作树已删除。客户端 SHALL 用存在的索引阶段展示删除差异，并提供「暂存删除」菜单及 Ctrl+D 确认入口。
- **AND** 确认后 SHALL 仅清除该文件的未合并索引条目。若文件重新出现，客户端 SHALL 报告状态已变化。
